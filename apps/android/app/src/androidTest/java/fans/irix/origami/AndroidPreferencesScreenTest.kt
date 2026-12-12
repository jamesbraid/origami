package fans.irix.origami

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiGuestLabel
import uniffi.origami_ffi.origamiSettingsLabel
import uniffi.origami_ffi.origamiUiString

class AndroidPreferencesScreenTest {
    @get:Rule val compose = createComposeRule()

    @Test fun storagePaneCanOpenDirectlyAndStartsCoreCheck() {
        var checks = 0
        compose.setContent {
            AndroidPreferences(
                preferences = AndroidPreferencesState(),
                expanded = false,
                onChange = {},
                onBack = {},
                storageUsage = AndroidStorageUsage(100uL, 200uL, 300uL),
                initialPane = 2,
                onCheckNow = { checks++ },
            )
        }
        compose.onNodeWithText(settingText(uniffi.origami_ffi.OrigamiUiString.CHECK_THOROUGHLY_ALSO_READS_THE)).assertIsDisplayed()
        compose.onNodeWithText(settingText(uniffi.origami_ffi.OrigamiUiString.CHECK_NOW)).performClick()
        compose.runOnIdle { assertEquals(1, checks) }
        compose.onNodeWithContentDescription(settingText(uniffi.origami_ffi.OrigamiUiString.BACK)).performClick()
        compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.IN_THE_BACKGROUND)).assertIsDisplayed()
    }

    @Test fun preferencesInputShowsMouseModeIndependentOfTouchMode() {
        compose.setContent {
            AndroidPreferences(
                preferences = AndroidPreferencesState(touchMode = AndroidTouchMode.DIRECT),
                expanded = false,
                onChange = {},
                onBack = {},
                initialPane = 1,
                releaseMouse = uniffi.origami_ffi.OrigamiShortcutItem("Release the mouse", "Ctrl+Alt"),
            )
        }
        compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.TOUCH)).assertIsDisplayed()
        compose.onNodeWithText(origamiGuestLabel(OrigamiGuestLabel.DIRECT_TOUCH)).assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.POINTER)).assertIsDisplayed()
        compose.onNodeWithText(settingText(uniffi.origami_ffi.OrigamiUiString.FOLLOW_MY_MOUSE)).assertIsDisplayed()
        compose.onNodeWithText("Release the mouse").assertIsDisplayed()
        compose.onNodeWithText("Ctrl+Alt").assertIsDisplayed()
    }
}
