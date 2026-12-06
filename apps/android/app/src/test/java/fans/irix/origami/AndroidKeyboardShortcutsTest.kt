package fans.irix.origami

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiCommand
import uniffi.origami_ffi.OrigamiEnabledWhen
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiShortcut
import uniffi.origami_ffi.OrigamiShortcutGroup
import uniffi.origami_ffi.OrigamiShortcutItem

class AndroidKeyboardShortcutsTest {
    @Test fun coreHelperRecordsConvertToKeyAndModifierInfo() {
        val catalog = androidShortcutCatalog(
            listOf(
                OrigamiShortcutGroup("Mouse", listOf(OrigamiShortcutItem("Release the mouse", "Ctrl+Alt"))),
                OrigamiShortcutGroup("View", listOf(OrigamiShortcutItem("Keyboard shortcuts", "Ctrl+?"))),
            ),
        )

        assertTrue(catalog.unsupported.isEmpty())
        assertEquals(
            listOf(AndroidShortcutInfoRecord("Release the mouse", KeyEvent.KEYCODE_ALT_LEFT, KeyEvent.META_CTRL_ON)),
            catalog.groups[0].shortcuts,
        )
        assertEquals(
            listOf(AndroidShortcutInfoRecord("Keyboard shortcuts", KeyEvent.KEYCODE_SLASH, KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON)),
            catalog.groups[1].shortcuts,
        )
    }

    @Test fun unsupportedCoreRecordsAreReportedInsteadOfSilentlyOmitted() {
        val catalog = androidShortcutCatalog(
            listOf(OrigamiShortcutGroup("View", listOf(OrigamiShortcutItem("Future command", "Ctrl+F13")))),
        )

        assertEquals(emptyList<AndroidShortcutInfoRecord>(), catalog.groups.single().shortcuts)
        assertEquals(
            listOf(
                UnsupportedAndroidShortcut(
                    "View", "Future command", "Ctrl+F13",
                    "Core key chord has no Android KeyEvent mapping",
                ),
            ),
            catalog.unsupported,
        )
    }

    @Test fun commandMatchingRequiresTheExactAndroidChordOnInitialKeyDown() {
        val commands = listOf(
            command("view.console", "Ctrl+Shift+O"),
            command("view.shortcuts", "Ctrl+?"),
            command("machine.pause", "Ctrl+P"),
            command("machine.resume", "Ctrl+P"),
            OrigamiCommand(
                "machine.start.linux", "Start", "Start the machine", OrigamiEnabledWhen.ALWAYS,
                listOf(OrigamiShortcut(OrigamiPlatform.LINUX, "Ctrl+Shift+R")),
            ),
        )

        assertEquals(
            listOf("view.console"),
            androidShortcutCommandIds(key(KeyEvent.KEYCODE_O, KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON), commands),
        )
        assertEquals(
            listOf("view.shortcuts"),
            androidShortcutCommandIds(key(KeyEvent.KEYCODE_SLASH, KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON), commands),
        )
        assertEquals(
            listOf("machine.pause", "machine.resume"),
            androidShortcutCommandIds(key(KeyEvent.KEYCODE_P, KeyEvent.META_CTRL_ON), commands),
        )
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_O, KeyEvent.META_CTRL_ON), commands).isEmpty())
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_O, KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON or KeyEvent.META_ALT_ON), commands).isEmpty())
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_O, KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON, KeyEvent.ACTION_UP), commands).isEmpty())
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_O, KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON, repeatCount = 1), commands).isEmpty())
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_O, KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON, flags = KeyEvent.FLAG_SOFT_KEYBOARD), commands).isEmpty())
    }

    @Test fun numberedMachineRangeMatchesOnlyItsNineExactChords() {
        val commands = listOf(command("window.show-machine", "Ctrl+Shift+1 to 9"))
        val modifiers = KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON
        for (digit in 1..9) {
            assertEquals(listOf("window.show-machine"),
                androidShortcutCommandIds(key(KeyEvent.KEYCODE_0 + digit, modifiers), commands))
        }
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_0, modifiers), commands).isEmpty())
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_1, KeyEvent.META_CTRL_ON), commands).isEmpty())
        assertTrue(androidShortcutCommandIds(key(KeyEvent.KEYCODE_1, modifiers or KeyEvent.META_ALT_ON), commands).isEmpty())
    }

    private fun command(id: String, accelerator: String) = OrigamiCommand(
        id,
        id,
        id,
        OrigamiEnabledWhen.ALWAYS,
        listOf(OrigamiShortcut(OrigamiPlatform.ANDROID, accelerator)),
    )

    private fun key(
        keyCode: Int,
        metaState: Int,
        action: Int = KeyEvent.ACTION_DOWN,
        repeatCount: Int = 0,
        flags: Int = 0,
    ) = AndroidShortcutEvent(keyCode, metaState, action, repeatCount, flags)
}
