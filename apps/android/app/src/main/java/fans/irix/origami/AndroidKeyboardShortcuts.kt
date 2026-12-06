package fans.irix.origami

import android.view.KeyEvent
import android.view.KeyboardShortcutGroup
import android.view.KeyboardShortcutInfo
import uniffi.origami_ffi.OrigamiCommand
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiShortcutGroup
import uniffi.origami_ffi.origamiShortcutGroups

internal data class AndroidShortcutInfoRecord(
    val label: String,
    val keyCode: Int,
    val modifiers: Int,
)

internal data class AndroidShortcutGroupRecord(
    val label: String,
    val shortcuts: List<AndroidShortcutInfoRecord>,
)

internal data class UnsupportedAndroidShortcut(
    val group: String,
    val label: String,
    val keys: String,
    val reason: String,
)

internal data class AndroidShortcutCatalog(
    val groups: List<AndroidShortcutGroupRecord>,
    val unsupported: List<UnsupportedAndroidShortcut>,
)

internal data class AndroidShortcutEvent(
    val keyCode: Int,
    val metaState: Int,
    val action: Int,
    val repeatCount: Int,
    val flags: Int = 0,
)

internal data class AndroidKeyChord(val keyCode: Int, val modifiers: Int)

internal fun androidShortcutCatalog(
    groups: List<OrigamiShortcutGroup> = origamiShortcutGroups(OrigamiPlatform.ANDROID),
): AndroidShortcutCatalog {
    val unsupported = mutableListOf<UnsupportedAndroidShortcut>()
    val converted = groups.map { group ->
        val shortcuts = group.items.mapNotNull { item ->
            val chord = parseAndroidAccelerator(item.keys)
            if (chord == null) {
                unsupported += UnsupportedAndroidShortcut(
                    group.title,
                    item.label,
                    item.keys,
                    "Core key chord has no Android KeyEvent mapping",
                )
                null
            } else AndroidShortcutInfoRecord(item.label, chord.keyCode, chord.modifiers)
        }
        AndroidShortcutGroupRecord(group.title, shortcuts)
    }
    return AndroidShortcutCatalog(converted, unsupported)
}

internal fun androidKeyboardShortcutGroups(
    groups: List<OrigamiShortcutGroup> = origamiShortcutGroups(OrigamiPlatform.ANDROID),
): List<KeyboardShortcutGroup> {
    val catalog = androidShortcutCatalog(groups)
    require(catalog.unsupported.isEmpty()) {
        catalog.unsupported.joinToString(prefix = "Unsupported Core Android shortcuts: ") {
            "${it.group}: ${it.label} (${it.keys}): ${it.reason}"
        }
    }
    return catalog.groups.map { group ->
        KeyboardShortcutGroup(
            group.label,
            group.shortcuts.map { shortcut ->
                KeyboardShortcutInfo(shortcut.label, shortcut.keyCode, shortcut.modifiers)
            },
        )
    }
}

internal fun androidShortcutCommandIds(
    event: KeyEvent,
    commands: List<OrigamiCommand>,
): List<String> = androidShortcutCommandIds(
    AndroidShortcutEvent(event.keyCode, event.metaState, event.action, event.repeatCount, event.flags),
    commands,
)

internal fun androidShortcutCommandIds(
    event: AndroidShortcutEvent,
    commands: List<OrigamiCommand>,
): List<String> {
    if (event.action != KeyEvent.ACTION_DOWN || event.repeatCount != 0 ||
        (event.flags and KeyEvent.FLAG_SOFT_KEYBOARD) != 0
    ) return emptyList()
    val actualModifiers = normalizedShortcutModifiers(event.metaState)
    return commands.filter { command ->
        command.shortcuts.any { shortcut ->
            shortcut.platform == OrigamiPlatform.ANDROID &&
                if (command.id == "window.show-machine" && shortcut.accelerator == "Ctrl+Shift+1 to 9") {
                    event.keyCode in KeyEvent.KEYCODE_1..KeyEvent.KEYCODE_9 &&
                        actualModifiers == (KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON)
                } else parseAndroidAccelerator(shortcut.accelerator)?.let { chord ->
                    chord.keyCode == event.keyCode && chord.modifiers == actualModifiers
                } == true
        }
    }.map { it.id }
}

internal fun parseAndroidAccelerator(accelerator: String): AndroidKeyChord? {
    val parts = accelerator.split('+')
    if (parts.isEmpty() || parts.any(String::isBlank)) return null
    var modifiers = 0
    for (part in parts.dropLast(1)) {
        val modifier = modifierFor(part) ?: return null
        modifiers = modifiers or modifier
    }
    val key = parts.last()
    val keyAsModifier = modifierFor(key)
    if (keyAsModifier != null) {
        val keyCode = when (key) {
            "Ctrl" -> KeyEvent.KEYCODE_CTRL_LEFT
            "Alt" -> KeyEvent.KEYCODE_ALT_LEFT
            "Shift" -> KeyEvent.KEYCODE_SHIFT_LEFT
            "Meta" -> KeyEvent.KEYCODE_META_LEFT
            else -> return null
        }
        return AndroidKeyChord(keyCode, modifiers)
    }
    val keyCode = keyCodeFor(key) ?: return null
    if (key == "?") modifiers = modifiers or KeyEvent.META_SHIFT_ON
    return AndroidKeyChord(keyCode, modifiers)
}

private fun modifierFor(name: String): Int? = when (name) {
    "Ctrl" -> KeyEvent.META_CTRL_ON
    "Alt" -> KeyEvent.META_ALT_ON
    "Shift" -> KeyEvent.META_SHIFT_ON
    "Meta" -> KeyEvent.META_META_ON
    else -> null
}

private fun keyCodeFor(name: String): Int? {
    if (name.length == 1 && name[0] in 'A'..'Z') return KeyEvent.KEYCODE_A + name[0].code - 'A'.code
    if (name.length == 1 && name[0] in '0'..'9') return KeyEvent.KEYCODE_0 + name[0].code - '0'.code
    if (name.length >= 2 && name[0] == 'F') {
        return name.drop(1).toIntOrNull()?.takeIf { it in 1..12 }?.let { KeyEvent.KEYCODE_F1 + it - 1 }
    }
    return when (name) {
        "?" -> KeyEvent.KEYCODE_SLASH
        "Delete" -> KeyEvent.KEYCODE_FORWARD_DEL
        "Backspace" -> KeyEvent.KEYCODE_DEL
        "Page Up" -> KeyEvent.KEYCODE_PAGE_UP
        "Page Down" -> KeyEvent.KEYCODE_PAGE_DOWN
        "Home" -> KeyEvent.KEYCODE_MOVE_HOME
        "End" -> KeyEvent.KEYCODE_MOVE_END
        "Tab" -> KeyEvent.KEYCODE_TAB
        "Escape" -> KeyEvent.KEYCODE_ESCAPE
        "Enter" -> KeyEvent.KEYCODE_ENTER
        "Space" -> KeyEvent.KEYCODE_SPACE
        else -> null
    }
}

private fun normalizedShortcutModifiers(metaState: Int): Int {
    var normalized = metaState
    fun add(aggregate: Int, left: Int, right: Int) {
        if ((normalized and (left or right)) != 0) normalized = normalized or aggregate
    }
    add(KeyEvent.META_CTRL_ON, KeyEvent.META_CTRL_LEFT_ON, KeyEvent.META_CTRL_RIGHT_ON)
    add(KeyEvent.META_ALT_ON, KeyEvent.META_ALT_LEFT_ON, KeyEvent.META_ALT_RIGHT_ON)
    add(KeyEvent.META_SHIFT_ON, KeyEvent.META_SHIFT_LEFT_ON, KeyEvent.META_SHIFT_RIGHT_ON)
    add(KeyEvent.META_META_ON, KeyEvent.META_META_LEFT_ON, KeyEvent.META_META_RIGHT_ON)
    val mask = KeyEvent.META_CTRL_ON or KeyEvent.META_ALT_ON or KeyEvent.META_SHIFT_ON or
        KeyEvent.META_META_ON or KeyEvent.META_SYM_ON or KeyEvent.META_FUNCTION_ON
    return normalized and mask
}
