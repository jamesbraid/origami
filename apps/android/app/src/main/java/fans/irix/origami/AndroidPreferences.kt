package fans.irix.origami

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiCachedDisk
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiShortcutItem
import uniffi.origami_ffi.origamiSizeLabel
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiGuestLabel
import uniffi.origami_ffi.origamiSettingsLabel
import uniffi.origami_ffi.origamiUiString

internal enum class AndroidTouchMode {
    TRACKPAD, DIRECT;

    fun label() = origamiGuestLabel(
        when (this) {
            TRACKPAD -> OrigamiGuestLabel.TRACKPAD
            DIRECT -> OrigamiGuestLabel.DIRECT_TOUCH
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
        icons = listOf(R.drawable.ic_tune, R.drawable.ic_keyboard, R.drawable.ic_storage),
        onBack = onBack,
        initialPane = initialPane,
        groupOnPhone = true,
    ) { pane ->
        when (pane) {
            0 -> {
                val keep = origamiUiString(OrigamiUiString.KEEP_RUNNING)
                val pause = origamiUiString(OrigamiUiString.PAUSE)
                SettingChoice(
                    origamiSettingsLabel(OrigamiSettingsLabel.IN_THE_BACKGROUND), if (preferences.pauseInBackground) pause else keep,
                    listOf(SettingOption(false, keep), SettingOption(true, pause)), true,
                ) { onChange(preferences.copy(pauseInBackground = it)) }
                if (!notificationsEnabled && onNotifications != null) {
                    SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.NOTIFICATIONS), icon = R.drawable.ic_notifications_off,
                        trailing = { TextButton(onClick = onNotifications) { Text(origamiSettingsLabel(OrigamiSettingsLabel.TURN_ON)) } })
                }
                PreferenceSwitch(
                    origamiSettingsLabel(OrigamiSettingsLabel.COPY_DISPLAY_MODE), preferences.copyMode,
                    origamiSettingsLabel(OrigamiSettingsLabel.USE_CPU_COPIES_FOR_NEW_SESSIONS),
                ) { onChange(preferences.copy(copyMode = it)) }
            }
            1 -> {
                SettingChoice(
                    origamiSettingsLabel(OrigamiSettingsLabel.TOUCH), preferences.touchMode.label(),
                    AndroidTouchMode.entries.map { SettingOption(it, it.label()) }, true,
                ) { onChange(preferences.copy(touchMode = it)) }
                SettingChoice(
                    origamiUiString(OrigamiUiString.POINTER), preferences.mouseMode.label(),
                    AndroidMouseMode.entries.map { SettingOption(it, it.label()) }, true,
                ) { onChange(preferences.copy(mouseMode = it)) }
                releaseMouse?.let { SettingValue(it.label, it.keys) }
                if (extraKeysSupported) {
                    PreferenceSwitch(origamiSettingsLabel(OrigamiSettingsLabel.EXTRA_KEYS_WITH_A_HARDWARE_KEYBOARD), preferences.extraKeys) {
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
                if (checkError != null) {
                    Text(checkError, Modifier.padding(horizontal = 16.dp), color = MaterialTheme.colorScheme.error)
                }
                if (checkInProgress) {
                    Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                        if (checkFraction == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                        else LinearProgressIndicator(progress = { checkFraction.coerceIn(0f, 1f) }, modifier = Modifier.fillMaxWidth())
                        checkProgress?.takeIf { it.isNotBlank() }?.let {
                            Text(it, Modifier.padding(top = 8.dp), style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    if (onCancelCheck != null) SettingActions {
                        TextButton(onClick = onCancelCheck) { Text(settingText(OrigamiUiString.CANCEL)) }
                    }
                } else if (onCheckNow != null) SettingActions(outlined = true) {
                    OutlinedButton(onClick = onCheckNow) { Text(settingText(OrigamiUiString.CHECK_NOW)) }
                }
                if (storageUsage != null) {
                    SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.USED_BY_MACHINES), origamiSizeLabel(storageUsage.machineBytes))
                    SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.USED_BY_DOWNLOADS), origamiSizeLabel(storageUsage.downloadBytes))
                    SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.FREE_ON_THIS_DEVICE), origamiSizeLabel(storageUsage.freeBytes))
                }
                if (cachedDisks != null) {
                    SectionHeader(settingText(OrigamiUiString.DOWNLOADED_DISKS))
                    if (cachedDisks.isEmpty()) SettingNote(settingText(OrigamiUiString.NO_DOWNLOADED_DISKS))
                    cachedDisks.forEach { disk ->
                        SettingValue(disk.label, origamiSizeLabel(disk.bytes), icon = R.drawable.ic_hard_drive,
                            trailing = if (onRemoveDownload != null) ({
                                TextButton(onClick = { confirmRemoval = disk.key }) {
                                    Text(settingText(OrigamiUiString.REMOVE))
                                }
                            }) else null)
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
    OrigamiListItem(
        headlineContent = { Text(title) },
        supportingContent = detail?.let { { Text(it) } },
        trailingContent = { Switch(checked, onCheckedChange = null, enabled = enabled) },
        modifier = Modifier.toggleable(checked, enabled = enabled, role = Role.Switch, onValueChange = onChange),
    )
}
