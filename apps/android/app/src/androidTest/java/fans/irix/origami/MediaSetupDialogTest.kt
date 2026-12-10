package fans.irix.origami

import android.net.Uri
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiOffering
import uniffi.origami_ffi.OrigamiAndroidOffering
import uniffi.origami_ffi.OrigamiAndroidMemoryAdmission
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiIdentityField
import uniffi.origami_ffi.OrigamiIdentityPreview
import uniffi.origami_ffi.OrigamiReadyDisk
import uniffi.origami_ffi.OrigamiDiskChoice
import uniffi.origami_ffi.origamiDiskOptions
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiTransferLabel
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiModelWithMemory

class MediaSetupDialogTest {
    @get:Rule val compose = createComposeRule()

    @Test fun catalogueFailureDisablesCreationAndOffersRetry() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        var catalogueError by mutableStateOf<String?>("Could not load machines.")
        var retries = 0
        compose.setContent {
            MediaSetup(listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                catalogueError = catalogueError, onRetry = {
                    retries++
                    catalogueError = null
                })
        }
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.onNodeWithText("Could not load machines.").assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CHECK_AGAIN)).performClick()
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        compose.runOnIdle { assertEquals(1, retries) }
    }

    @Test fun coreIdentityProblemIsShownAndBlocksCreation() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val preview = OrigamiIdentityPreview(7u, "08:00:69:00:00:07", true,
            "Machine ID 7 is already in use.", OrigamiIdentityField.ID)
        compose.setContent {
            MediaSetup(listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                identityPreview = preview, onPreviewIdentity = {}, identityCaption = "Core caption")
        }
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.onNodeWithTag("setup-advanced").performScrollTo().performClick()
        compose.onNodeWithTag("setup-identity-error").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Core caption").performScrollTo().assertIsDisplayed()
    }

    @Test fun coreAddressProblemIsShownAndBlocksCreation() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val preview = OrigamiIdentityPreview(
            7u, "invalid", false,
            "Write the address as six pairs of hex digits, such as 08:00:69:e1:00:30.",
            OrigamiIdentityField.ADDRESS,
        )
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                identityDraft = AndroidIdentityDraft(AndroidIdentityMode.MANUAL, "7", AndroidAddressMode.CUSTOM, "invalid"),
                identityPreview = preview, onPreviewIdentity = {},
            )
        }
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.onNodeWithTag("setup-advanced").performScrollTo().performClick()
        compose.onNodeWithTag("setup-ethernet-address").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("setup-identity-error").performScrollTo().assertIsDisplayed()
    }

    @Test fun validCustomIdentityIsPassedUnchangedToCreate() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val draft = AndroidIdentityDraft(AndroidIdentityMode.MANUAL, "42", AndroidAddressMode.CUSTOM, "08:00:69:00:00:2A")
        var created: AndroidIdentityDraft? = null
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                identityDraft = draft,
                identityPreview = OrigamiIdentityPreview(42u, "08:00:69:00:00:2A", false, null, null),
                onPreviewIdentity = {},
                onCreateWithIdentity = { created = it },
            )
        }
        compose.onNodeWithTag("setup-create").assertIsEnabled().performClick()
        compose.runOnIdle { assertEquals(draft, created) }
    }

    @Test fun noDiskUsesTheCoreOptionOnlyWhenItsAtomicCreateCallbackIsAvailable() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val noDisk = origamiDiskOptions(false).first { it.choice == OrigamiDiskChoice.NO_DISK }
        val selectedChoice = mutableStateOf(OrigamiDiskChoice.IMAGE)
        val atomicCreate = mutableStateOf<((OrigamiDiskChoice) -> Unit)?>({ selectedChoice.value = it })
        var created = 0
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                diskChoice = selectedChoice.value,
                onDiskChoice = atomicCreate.value,
                onCreateWithIdentity = { created++ },
            )
        }

        compose.onNodeWithText(noDisk.title).performScrollTo().performClick()
        compose.onNodeWithTag("setup-create").assertIsEnabled().performClick()
        compose.runOnIdle {
            assertEquals(OrigamiDiskChoice.NO_DISK, selectedChoice.value)
            assertEquals(1, created)
            selectedChoice.value = OrigamiDiskChoice.IMAGE
            atomicCreate.value = null
        }
        compose.onNodeWithText(noDisk.title).assertDoesNotExist()
    }

    @Test fun coreNameProblemIsInlineAndCreateRetryKeepsFormValues() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val problem = mutableStateOf<String?>("Choose a name that does not start with .origami-create-.")
        val validatingName = mutableStateOf(false)
        var name by mutableStateOf(".origami-create-test")
        var retries = 0
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, name, Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, "The disk image could not be copied.",
                onSelect = {}, onName = { name = it }, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                nameProblem = problem.value,
                nameValidationPending = validatingName.value,
                onValidateName = { value ->
                    problem.value = if (value.startsWith(".origami-create-")) {
                        "Choose a name that does not start with .origami-create-."
                    } else null
                },
                retryCreation = { retries++ },
            )
        }
        compose.onNodeWithTag("setup-name-error").assertIsDisplayed()
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.onNodeWithText("The disk image could not be copied.").assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START_AGAIN)).performClick()
        compose.runOnIdle { assertEquals(1, retries) }
        compose.onNodeWithTag("setup-name").performTextReplacement("Indy")
        compose.onNodeWithTag("setup-name-error").assertDoesNotExist()
        compose.onNodeWithTag("setup-name").assertIsDisplayed()
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        compose.runOnIdle { assertEquals("Indy", name) }
        compose.runOnIdle { validatingName.value = true }
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.runOnIdle { validatingName.value = false }
        compose.onNodeWithTag("setup-create").assertIsEnabled()
    }

    @Test fun stagedImageNameNeedsNoContentUriAndNewPickerReplacesIt() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val stagedName = mutableStateOf<String?>("staged-disk.chd")
        var pickerRequests = 0
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                null, false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {
                    pickerRequests++
                    stagedName.value = null
                }, onCreate = {}, onCancel = {},
                diskChoice = OrigamiDiskChoice.IMAGE,
                externalDiskName = stagedName.value,
            )
        }
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        compose.onNodeWithText("staged-disk.chd").assertIsDisplayed()
        compose.onNodeWithText(origamiTransferLabel(OrigamiTransferLabel.CHANGE_DISK)).performClick()
        compose.onNodeWithText("staged-disk.chd").assertDoesNotExist()
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.runOnIdle { assertEquals(1, pickerRequests) }
    }

    @Test fun coreDiskProblemShowsUnderDiskAndBlocksCreate() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val diskProblem = mutableStateOf<String?>(null)
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                diskChoice = OrigamiDiskChoice.IMAGE,
                diskProblem = diskProblem.value,
            )
        }
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        compose.runOnIdle { diskProblem.value = "Choose a different disk image." }
        compose.onNodeWithTag("setup-disk-error").assertIsDisplayed()
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
    }

    @Test fun typedFirmwareProblemShowsUnderPromAndBlocksCreate() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val firmwareProblem = mutableStateOf<String?>("The PROM image could not be read.")
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                diskChoice = OrigamiDiskChoice.IMAGE, firmwareProblem = firmwareProblem.value,
            )
        }
        compose.onNodeWithTag("setup-firmware-error").assertIsDisplayed()
        compose.onNodeWithText("The PROM image could not be read.").assertIsDisplayed()
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.runOnIdle { firmwareProblem.value = null }
        compose.onNodeWithTag("setup-create").assertIsEnabled()
    }

    @Test fun coreMemoryOptionsGateDefaultAndAllowASelectedSmallerSize() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(64u, 128u))
        val blocked = "Needs more memory than this device has"
        val admissions = listOf(
            OrigamiAndroidMemoryAdmission(64u, true, 512uL * 1024uL * 1024uL, 364uL * 1024uL * 1024uL, null),
            OrigamiAndroidMemoryAdmission(128u, false, 512uL * 1024uL * 1024uL, 428uL * 1024uL * 1024uL, blocked),
        )
        var memory by mutableStateOf<UInt?>(128u)
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", Uri.parse("content://fixture/rom.bin"),
                Uri.parse("content://fixture/disk.chd"), false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                offeringAdmissions = listOf(OrigamiAndroidOffering(offering, admissions)),
                memoryPerNodeMib = memory,
                onMemoryPerNode = { memory = it },
            )
        }
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.onNodeWithTag("setup-memory-error").assertIsDisplayed()
        compose.onNodeWithText(settingText(OrigamiUiString.MEMORY_PER_NODE)).performClick()
        compose.onNodeWithText("64 MiB").performClick()
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        compose.onNodeWithText("128 MiB").assertDoesNotExist()
        compose.runOnIdle { assertEquals(64u, memory) }
    }

    @Test fun modelIsVisibleButDisabledWhenEveryCoreMemoryValueIsTooLarge() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val admission = OrigamiAndroidMemoryAdmission(
            128u, false, 128uL * 1024uL * 1024uL, 428uL * 1024uL * 1024uL,
            "Needs more memory than this device has",
        )
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", null, null, false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                offeringAdmissions = listOf(OrigamiAndroidOffering(offering, listOf(admission))),
            )
        }
        compose.onNodeWithTag("setup-model").performClick()
        compose.onNodeWithText(origamiModelWithMemory("Indy", 128u)).assertIsNotEnabled()
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
    }

    @Test fun aModelWithAnyAllowedMemoryCanBeSelectedDespiteItsBlockedDefault() {
        val blockedDefault = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(64u, 128u))
        val admissions = OrigamiAndroidOffering(
            blockedDefault,
            listOf(
                OrigamiAndroidMemoryAdmission(64u, true, 512uL, 364uL, null),
                OrigamiAndroidMemoryAdmission(128u, false, 512uL, 428uL, "Needs more memory than this device has"),
            ),
        )
        compose.setContent {
            MediaSetup(
                listOf(blockedDefault), blockedDefault, "Indy", null, null, false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                offeringAdmissions = listOf(admissions),
                memoryPerNodeMib = 128u,
            )
        }
        compose.onNodeWithTag("setup-model").performClick()
        compose.onNodeWithText(origamiModelWithMemory("Indy", 128u)).assertIsEnabled()
    }

    @Test fun choosingAnotherOfferingResetsIdentityToAutomatic() {
        val indy = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val other = OrigamiOffering("indy.2", "Indy test", "iris", "indy", "indy", "Indy test",
            true, true, 1u, 1u, 128u, listOf(128u))
        var selected by mutableStateOf(indy)
        var draft by mutableStateOf(AndroidIdentityDraft(AndroidIdentityMode.MANUAL, "7"))
        compose.setContent {
            MediaSetup(listOf(indy, other), selected, "Indy", null, null, false, null,
                onSelect = { selected = it }, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                identityDraft = draft, onIdentityDraftChange = { draft = it }, onPreviewIdentity = {})
        }
        compose.onNodeWithTag("setup-model").performClick()
        compose.onNodeWithText(origamiModelWithMemory("Indy test", 128u)).performClick()
        compose.runOnIdle {
            assertEquals(AndroidIdentityDraft(), draft)
            assertEquals(other, selected)
        }
    }

    @Test fun readyDiskRequiresLoadedSelectionAndLocalModeRequiresFiles() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        val ready = ReadyDiskSelection()
        val request = ready.load("iris:indy.1")
        var useReady by mutableStateOf(true)
        var prom by mutableStateOf<Uri?>(null)
        compose.setContent {
            MediaSetup(listOf(offering), offering, "Indy", prom, null, false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                ready = ready, useReady = useReady, onDiskMode = { useReady = it })
        }
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.runOnIdle {
            ready.complete(request, listOf(OrigamiReadyDisk("one", "6.5", 123uL, true, "IRIX 6.5, downloaded")))
        }
        compose.onNodeWithText("IRIX 6.5, downloaded").assertExists()
        compose.onNodeWithText(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_ROM)).assertExists()
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.runOnIdle { prom = Uri.parse("content://fixture/rom.bin") }
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        val image = origamiDiskOptions(true).first { it.choice == OrigamiDiskChoice.IMAGE }
        compose.onNodeWithText(image.title).performClick()
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
    }

    @Test fun qemuReadyDiskDoesNotRequireProm() {
        val offering = OrigamiOffering("octane2.1", "Octane2", "qemu", "octane2", "octane2", "Octane2",
            true, true, 1u, 1u, 128u, listOf(128u))
        val ready = ReadyDiskSelection()
        val request = ready.load("qemu:octane2.1")
        ready.complete(request, listOf(OrigamiReadyDisk("one", "6.5", 123uL, false, "IRIX 6.5")))
        compose.setContent {
            MediaSetup(listOf(offering), offering, "Octane2", null, null, false, null,
                onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                ready = ready, useReady = true)
        }
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        compose.onNodeWithText(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_ROM)).assertDoesNotExist()
    }

    @Test fun qemuImageDiskUsesBundledFirmwareWithoutPromPicker() {
        val offering = OrigamiOffering("octane2.1", "Octane2", "qemu", "octane2", "octane2", "Octane2",
            true, true, 1u, 1u, 128u, listOf(128u))
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Octane2", null, Uri.parse("content://fixture/disk.chd"),
                false, null, onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                diskChoice = OrigamiDiskChoice.IMAGE,
            )
        }
        compose.onNodeWithTag("setup-create").assertIsEnabled()
        compose.onNodeWithText(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_ROM)).assertDoesNotExist()
    }

    @Test fun irisImageDiskStillRequiresLocalProm() {
        val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
            true, true, 1u, 1u, 128u, listOf(128u))
        compose.setContent {
            MediaSetup(
                listOf(offering), offering, "Indy", null, Uri.parse("content://fixture/disk.chd"),
                false, null, onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {},
                diskChoice = OrigamiDiskChoice.IMAGE,
            )
        }
        compose.onNodeWithTag("setup-create").assertIsNotEnabled()
        compose.onNodeWithText(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_ROM)).assertIsDisplayed()
    }

    @Test fun tabletDialogKeepsLibraryBehindAndUsesBoundedWidth() {
        var show by mutableStateOf(true)
        compose.setContent {
            Box(Modifier.fillMaxSize().testTag("library-under-setup")) { Text("Library") }
            if (show) MediaSetupDialog(onDismiss = { show = false }) { Text("Setup") }
        }
        compose.onNodeWithTag("library-under-setup").assertExists()
        compose.onNodeWithTag("setup-dialog").assertIsDisplayed()
        // The dialog is capped even when the window is wider than the form.
        val width = compose.onNodeWithTag("setup-dialog").fetchSemanticsNode().size.width
        val maxWidth = with(compose.density) { 560.dp.roundToPx() }
        assertTrue("dialog exceeds 560 dp", width <= maxWidth)
    }
}
