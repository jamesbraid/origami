package fans.irix.origami

import androidx.compose.runtime.MutableState
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class SetupBackStateTest {
    @get:Rule val compose = createAndroidComposeRule<MainActivity>()

    @Test fun restoredDraftWaitsForConfirmationWhileCatalogueIsPending() {
        compose.activityRule.scenario.onActivity { activity ->
            fun field(name: String) = MainActivity::class.java.getDeclaredField(name).apply { isAccessible = true }
            @Suppress("UNCHECKED_CAST")
            fun state(name: String) = field(name + "\$delegate").get(activity) as MutableState<Any?>
            val dismiss = MainActivity::class.java.getDeclaredMethod("dismissSetup").apply { isAccessible = true }
            fun reset() {
                state("setup").value = true
                state("discardSetup").value = false
                state("importing").value = false
                state("newName").value = ""
                state("promUri").value = null
                state("diskUri").value = null
                state("selectedOffering").value = null
                state("identityDraft").value = AndroidIdentityDraft()
                state("setupMemoryMib").value = null
                state("noSystemDisk").value = false
                state("useReadyDisk").value = false
                state("externalForSetup").value = false
                field("restoreOfferingKey").set(activity, null)
                field("restoreReadyDisk").set(activity, null)
                field("diskChoiceTouched").set(activity, false)
            }
            reset()
            dismiss.invoke(activity)
            assertEquals(false, state("setup").value)
            assertEquals(false, state("discardSetup").value)
            val cases = listOf<Pair<String, () -> Unit>>(
                "offering" to { field("restoreOfferingKey").set(activity, "fake:1") },
                "identity" to { state("identityDraft").value = AndroidIdentityDraft(mode = AndroidIdentityMode.MANUAL, id = "7") },
                "memory" to { state("setupMemoryMib").value = 256u },
                "disk choice" to { field("diskChoiceTouched").set(activity, true) },
                "ready disk" to { field("restoreReadyDisk").set(activity, "disk") },
            )
            for ((name, edit) in cases) {
                reset()
                edit()
                dismiss.invoke(activity)
                assertEquals("$name draft was dismissed", true, state("setup").value)
                assertEquals("$name draft did not request confirmation", true, state("discardSetup").value)
            }
        }
    }

    @Test fun tabletFullscreenBackLeavesFullscreenBeforeLibrary() {
        compose.activityRule.scenario.onActivity { activity ->
            fun field(name: String) = MainActivity::class.java.getDeclaredField(name).apply { isAccessible = true }
            @Suppress("UNCHECKED_CAST")
            val fullscreen = field("fullScreen\$delegate").get(activity) as MutableState<Boolean>
            val navigation = field("navigation").get(activity) as LibraryNavigation
            val back = MainActivity::class.java.getDeclaredMethod("backFromGuest", Boolean::class.javaPrimitiveType)
                .apply { isAccessible = true }
            navigation.select("tablet-machine")
            fullscreen.value = true
            back.invoke(activity, true)
            assertEquals(false, fullscreen.value)
            assertEquals("tablet-machine", navigation.selectedKey)
            back.invoke(activity, true)
            assertEquals(null, navigation.selectedKey)
        }
    }
}
