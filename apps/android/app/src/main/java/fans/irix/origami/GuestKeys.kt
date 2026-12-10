package fans.irix.origami

import android.os.SystemClock
import android.view.KeyEvent
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiKeyName
import uniffi.origami_ffi.origamiFunctionKey
import uniffi.origami_ffi.origamiKeyCap
import uniffi.origami_ffi.origamiKeyLocked
import uniffi.origami_ffi.origamiKeyOn
import uniffi.origami_ffi.origamiKeySpoken

private data class GuestKeyButton(val label: String, val spoken: String, val keyCode: Int)

private fun key(name: OrigamiKeyName, keyCode: Int) =
    GuestKeyButton(origamiKeyCap(name), origamiKeySpoken(name), keyCode)

private fun guestKeyPages(): List<List<GuestKeyButton>> = listOf(
    listOf(
        key(OrigamiKeyName.ESC, KeyEvent.KEYCODE_ESCAPE), key(OrigamiKeyName.TAB, KeyEvent.KEYCODE_TAB),
        key(OrigamiKeyName.CONTROL, KeyEvent.KEYCODE_CTRL_LEFT), key(OrigamiKeyName.ALT, KeyEvent.KEYCODE_ALT_LEFT),
        key(OrigamiKeyName.SHIFT, KeyEvent.KEYCODE_SHIFT_LEFT), key(OrigamiKeyName.ARROW_LEFT, KeyEvent.KEYCODE_DPAD_LEFT),
        key(OrigamiKeyName.ARROW_UP, KeyEvent.KEYCODE_DPAD_UP), key(OrigamiKeyName.ARROW_DOWN, KeyEvent.KEYCODE_DPAD_DOWN),
        key(OrigamiKeyName.ARROW_RIGHT, KeyEvent.KEYCODE_DPAD_RIGHT),
    ),
    (KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12).mapIndexed { i, code ->
        val cap = origamiFunctionKey((i + 1).toUByte())
        GuestKeyButton(cap, cap, code)
    } + listOf(
        key(OrigamiKeyName.HOME, KeyEvent.KEYCODE_MOVE_HOME), key(OrigamiKeyName.END, KeyEvent.KEYCODE_MOVE_END),
        key(OrigamiKeyName.PAGE_UP, KeyEvent.KEYCODE_PAGE_UP), key(OrigamiKeyName.PAGE_DOWN, KeyEvent.KEYCODE_PAGE_DOWN),
        key(OrigamiKeyName.INSERT, KeyEvent.KEYCODE_INSERT), key(OrigamiKeyName.DELETE, KeyEvent.KEYCODE_FORWARD_DEL),
    ),
)

@Composable
internal fun GuestExtraKeys(
    input: GuestInput,
    modifierState: GuestModifierState,
    modifier: Modifier = Modifier,
) {
    var page by remember { mutableIntStateOf(0) }
    androidx.compose.runtime.DisposableEffect(input, modifierState) {
        onDispose { modifierState.releaseAll().forEach { input.virtualKeyEvent(it, false) } }
    }
    Row(modifier.fillMaxWidth().height(48.dp).horizontalScroll(rememberScrollState()), horizontalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(4.dp)) {
        guestKeyPages()[page].forEach { item ->
            val modifierName = when (item.keyCode) {
                KeyEvent.KEYCODE_CTRL_LEFT -> "control"
                KeyEvent.KEYCODE_ALT_LEFT -> "alt"
                KeyEvent.KEYCODE_SHIFT_LEFT -> "shift"
                else -> null
            }
            val state = modifierName?.let(modifierState::state)
            val accessibleName = item.spoken
            if (modifierName != null) {
                GuestModifierButton(input, modifierState, modifierName, item, accessibleName, state ?: GuestModifierState.State.OFF)
            } else FilledTonalButton(
                onClick = {
                    input.tapKey(item.keyCode)
                },
                modifier = Modifier.padding(vertical = 2.dp).testTag("guest-key-${item.keyCode}")
                    .semantics { contentDescription = accessibleName },
            ) { Text(item.label) }
        }
        FilledTonalButton(onClick = { page = 1 - page }, modifier = Modifier.padding(vertical = 2.dp).testTag("guest-key-more")) {
            Text(origamiKeyCap(OrigamiKeyName.MORE_KEYS), Modifier.semantics { contentDescription = origamiKeySpoken(OrigamiKeyName.MORE_KEYS) })
        }
    }
}

@Composable
private fun GuestModifierButton(
    input: GuestInput,
    state: GuestModifierState,
    name: String,
    key: GuestKeyButton,
    accessibleName: String,
    value: GuestModifierState.State,
) {
    val sendTap = {
        val previous = state.state(name)
        val next = state.tap(name, System.currentTimeMillis())
        if (previous == GuestModifierState.State.OFF) input.virtualKeyEvent(key.keyCode, true)
        if (next == GuestModifierState.State.OFF) input.virtualKeyEvent(key.keyCode, false)
    }
    val stateDescription = when (value) {
        GuestModifierState.State.LATCHED -> origamiKeyOn(accessibleName)
        GuestModifierState.State.LOCKED -> origamiKeyLocked(accessibleName)
        else -> ""
    }
    Surface(
        modifier = Modifier.padding(vertical = 2.dp).testTag("guest-key-${key.keyCode}")
            .semantics {
                contentDescription = accessibleName
                this.stateDescription = stateDescription
                role = Role.Button
                onClick { sendTap(); true }
            }
            .pointerInput(input, state, name) {
                detectTapGestures(onPress = press@{
                    val pressGeneration = state.generation
                    val before = state.state(name)
                    if (before == GuestModifierState.State.OFF) input.virtualKeyEvent(key.keyCode, true)
                    val started = SystemClock.uptimeMillis()
                    val released = tryAwaitRelease()
                    if (state.generation != pressGeneration) return@press
                    val held = SystemClock.uptimeMillis() - started >= 350
                    if (!released || held) {
                        if (before != GuestModifierState.State.LOCKED) input.virtualKeyEvent(key.keyCode, false)
                        if (before != GuestModifierState.State.LOCKED) state.set(name, GuestModifierState.State.OFF)
                    } else {
                        val next = state.tapAfterPress(name, System.currentTimeMillis(), pressGeneration) ?: return@press
                        if (next == GuestModifierState.State.OFF) input.virtualKeyEvent(key.keyCode, false)
                    }
                })
            },
        shape = RoundedCornerShape(50),
        color = if (value == GuestModifierState.State.OFF) MaterialTheme.colorScheme.secondaryContainer
            else MaterialTheme.colorScheme.primaryContainer,
    ) {
        Box(Modifier.height(40.dp).padding(horizontal = 16.dp), contentAlignment = androidx.compose.ui.Alignment.Center) {
            Text(key.label)
        }
    }
}

internal class GuestModifierState {
    enum class State { OFF, LATCHED, LOCKED }
    private val states = mutableStateMapOf("control" to State.OFF, "alt" to State.OFF, "shift" to State.OFF)
    private val taps = mutableStateMapOf<String, Long>()
    var generation: Long = 0
        private set
    fun state(name: String) = states[name] ?: State.OFF
    fun set(name: String, state: State) { states[name] = state }
    fun tap(name: String, now: Long): State {
        val previous = state(name)
        val next = when {
            previous == State.LOCKED -> State.OFF
            previous == State.LATCHED && now - (taps[name] ?: Long.MIN_VALUE) <= 350 -> State.LOCKED
            previous == State.LATCHED -> State.OFF
            else -> State.LATCHED
        }
        states[name] = next
        taps[name] = now
        return next
    }
    fun tapAfterPress(name: String, now: Long, pressGeneration: Long): State? =
        if (pressGeneration == generation) tap(name, now) else null
    fun consume(): List<Int> = releaseWhere { it == State.LATCHED }
    fun releaseAll(): List<Int> {
        generation++
        return releaseWhere { it != State.OFF }
    }
    fun clear() {
        generation++
        states.keys.toList().forEach { states[it] = State.OFF }
    }

    private fun releaseWhere(predicate: (State) -> Boolean): List<Int> =
        states.filterValues(predicate).keys.mapNotNull { name ->
            val keyCode = when (name) {
                "control" -> KeyEvent.KEYCODE_CTRL_LEFT
                "alt" -> KeyEvent.KEYCODE_ALT_LEFT
                "shift" -> KeyEvent.KEYCODE_SHIFT_LEFT
                else -> null
            }
            if (keyCode != null) states[name] = State.OFF
            keyCode
        }
}
