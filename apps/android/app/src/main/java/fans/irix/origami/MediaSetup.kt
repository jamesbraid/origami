package fans.irix.origami

import android.net.Uri
import android.content.ContentResolver
import android.provider.OpenableColumns
import android.os.CancellationSignal
import androidx.annotation.DrawableRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.MenuAnchorType
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.produceState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import uniffi.origami_ffi.OrigamiOffering
import uniffi.origami_ffi.OrigamiDiskChoice
import uniffi.origami_ffi.OrigamiReadyDisk
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiIdentityPreview
import uniffi.origami_ffi.OrigamiIdentityField
import uniffi.origami_ffi.OrigamiAndroidOffering
import uniffi.origami_ffi.origamiDiskOptions
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiSettingsLabel
import uniffi.origami_ffi.origamiTransferLabel
import uniffi.origami_ffi.origamiEngineName
import uniffi.origami_ffi.origamiMib
import uniffi.origami_ffi.origamiModelWithMemory
import uniffi.origami_ffi.origamiRequiresLocalProm
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.Job
import kotlinx.coroutines.InternalCoroutinesApi

internal fun setupCanCreate(hasOffering: Boolean, name: String, hasProm: Boolean, hasDisk: Boolean, busy: Boolean): Boolean =
    hasOffering && name.isNotBlank() && hasProm && hasDisk && !busy

private val numericDocumentId = Regex("(?:[A-Za-z][A-Za-z0-9_.-]*:)?[0-9]+")

internal fun setupMediaName(displayName: String?, pathSegment: String?, fallback: String): String {
    val name = displayName?.takeIf { it.isNotBlank() } ?: pathSegment?.takeUnless(numericDocumentId::matches)
    return name?.substringAfterLast('/')?.substringAfterLast('\\')?.takeIf { it.isNotBlank() } ?: fallback
}

@OptIn(InternalCoroutinesApi::class)
private suspend fun documentDisplayName(resolver: ContentResolver, uri: Uri): String? = withContext(Dispatchers.IO) {
    val signal = CancellationSignal()
    val cancellation = currentCoroutineContext()[Job]?.invokeOnCompletion(onCancelling = true) { signal.cancel() }
    try {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null, signal)?.use { cursor ->
            val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (index >= 0 && cursor.moveToFirst() && !cursor.isNull(index)) cursor.getString(index) else null
        }
    } catch (_: Exception) {
        null
    } finally {
        cancellation?.dispose()
    }
}

@Composable
internal fun MediaSetupDialog(onDismiss: () -> Unit, content: @Composable () -> Unit) {
    Dialog(onDismissRequest = onDismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(
            modifier = Modifier.widthIn(max = 560.dp).fillMaxWidth().fillMaxHeight(0.9f).testTag("setup-dialog"),
            shape = MaterialTheme.shapes.extraLarge,
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
        ) { content() }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MediaSetup(
    offerings: List<OrigamiOffering>, selected: OrigamiOffering?, name: String,
    prom: Uri?, disk: Uri?, busy: Boolean, message: String?,
    onSelect: (OrigamiOffering) -> Unit, onName: (String) -> Unit,
    onProm: () -> Unit, onDisk: () -> Unit, onCreate: () -> Unit, onCancel: () -> Unit,
    progress: Float? = null,
    loading: Boolean = false,
    catalogueError: String? = null,
    onRetry: () -> Unit = {},
    ready: ReadyDiskSelection? = null,
    useReady: Boolean = false,
    onDiskMode: (Boolean) -> Unit = {},
    onReadyDisk: (String) -> Unit = {},
    onReadyRetry: () -> Unit = {},
    diskChoice: OrigamiDiskChoice? = null,
    onDiskChoice: ((OrigamiDiskChoice) -> Unit)? = null,
    nameProblem: String? = null,
    nameValidationPending: Boolean = false,
    onValidateName: ((String) -> Unit)? = null,
    diskProblem: String? = null,
    firmwareProblem: String? = null,
    retryCreation: (() -> Unit)? = null,
    externalDiskName: String? = null,
    identityDraft: AndroidIdentityDraft? = null,
    identityPreview: OrigamiIdentityPreview? = null,
    identityCaption: String? = null,
    onIdentityDraftChange: ((AndroidIdentityDraft) -> Unit)? = null,
    onPreviewIdentity: ((AndroidIdentityDraft) -> Unit)? = null,
    onCreateWithIdentity: ((AndroidIdentityDraft) -> Unit)? = null,
    offeringAdmissions: List<OrigamiAndroidOffering>? = null,
    memoryPerNodeMib: UInt? = null,
    onMemoryPerNode: ((UInt?) -> Unit)? = null,
    onCreateWithOptions: ((AndroidIdentityDraft, UInt?) -> Unit)? = null,
) {
    var localIdentityDraft by rememberSaveable { mutableStateOf(AndroidIdentityDraft()) }
    var localMemoryPerNodeMib by rememberSaveable { mutableStateOf<UInt?>(null) }
    var advanced by rememberSaveable { mutableStateOf(false) }
    val currentIdentity = identityDraft ?: localIdentityDraft
    val currentMemoryPerNodeMib = if (onMemoryPerNode != null) memoryPerNodeMib else memoryPerNodeMib ?: localMemoryPerNodeMib
    val selectedDiskChoice = diskChoice ?: if (useReady) OrigamiDiskChoice.READY else OrigamiDiskChoice.IMAGE
    val selectedDiskProblem = diskProblem.takeIf { selectedDiskChoice == OrigamiDiskChoice.IMAGE }
    val identityProblem = identityPreview?.problem
    val identityReady = onPreviewIdentity == null || identityPreview?.problem == null && identityPreview != null
    fun changeIdentity(next: AndroidIdentityDraft) {
        if (identityDraft == null) localIdentityDraft = next
        onIdentityDraftChange?.invoke(next)
    }
    fun selectOffering(next: OrigamiOffering) {
        val previous = selected
        if (previous == null || previous.id != next.id || previous.engine != next.engine) {
            changeIdentity(AndroidIdentityDraft())
            if (onMemoryPerNode == null) localMemoryPerNodeMib = null
            onMemoryPerNode?.invoke(null)
        }
        onSelect(next)
    }
    fun changeMemoryPerNode(next: UInt?) {
        if (onMemoryPerNode == null) localMemoryPerNodeMib = next
        onMemoryPerNode?.invoke(next)
    }
    LaunchedEffect(selected?.id, selected?.engine, currentIdentity) {
        if (selected != null) onPreviewIdentity?.invoke(currentIdentity)
    }
    val resolver = LocalContext.current.contentResolver
    val promResult by produceState<Pair<Uri, String?>?>(initialValue = null, prom) {
        value = prom?.let { uri -> uri to documentDisplayName(resolver, uri) }
    }
    val diskResult by produceState<Pair<Uri, String?>?>(initialValue = null, disk) {
        value = disk?.let { uri -> uri to documentDisplayName(resolver, uri) }
    }
    val promName = promResult?.takeIf { it.first == prom }?.second
    val diskName = diskResult?.takeIf { it.first == disk }?.second
    val validOffering = selected != null && offerings.any { it.id == selected.id && it.engine == selected.engine }
    val selectedOffering = selected
    val selectedAdmissions = offeringAdmissions?.firstOrNull {
        selectedOffering != null && it.offering.id == selectedOffering.id && it.offering.engine == selectedOffering.engine
    }?.memory.orEmpty()
    val selectedMemory = currentMemoryPerNodeMib ?: selected?.memoryDefaultMib
    val memoryAllowed = offeringAdmissions == null || selectedMemory != null &&
        selectedAdmissions.firstOrNull { it.memoryPerNodeMib == selectedMemory }?.allowed == true
    val needsProm = when (selectedDiskChoice) {
        OrigamiDiskChoice.READY -> selected?.let { origamiRequiresLocalProm(it.engine) } == true
        OrigamiDiskChoice.IMAGE -> selected?.let { origamiRequiresLocalProm(it.engine) } == true
        OrigamiDiskChoice.NO_DISK -> selected?.let { origamiRequiresLocalProm(it.engine) } == true
        OrigamiDiskChoice.INSTALL -> false
    }
    val diskReady = when (selectedDiskChoice) {
        OrigamiDiskChoice.READY -> ready?.loading == false && ready.selected != null
        OrigamiDiskChoice.IMAGE -> (disk != null || !externalDiskName.isNullOrBlank()) && diskProblem == null
        OrigamiDiskChoice.NO_DISK -> onDiskChoice != null
        OrigamiDiskChoice.INSTALL -> false
    }
    val canCreate = identityReady && nameProblem == null && !nameValidationPending && memoryAllowed && !loading &&
        catalogueError == null && selectedDiskProblem == null && firmwareProblem == null &&
        setupCanCreate(validOffering, name, !needsProm || prom != null, diskReady, busy)
    fun chooseDisk(choice: OrigamiDiskChoice) {
        if (onDiskChoice != null) onDiskChoice(choice)
        else onDiskMode(choice == OrigamiDiskChoice.READY)
    }
    val create = {
        when {
            onCreateWithOptions != null -> onCreateWithOptions.invoke(currentIdentity, selectedMemory)
            onCreateWithIdentity != null -> onCreateWithIdentity.invoke(currentIdentity)
            else -> onCreate()
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        val dialog = maxWidth >= 600.dp
        Surface(
            modifier = Modifier.widthIn(max = if (dialog) 560.dp else maxWidth).fillMaxWidth().fillMaxHeight(if (dialog) 0.9f else 1f),
            shape = if (dialog) MaterialTheme.shapes.extraLarge else MaterialTheme.shapes.extraSmall,
            color = if (dialog) MaterialTheme.colorScheme.surfaceContainerHigh else MaterialTheme.colorScheme.surface,
        ) {
            Column(Modifier.fillMaxSize()) {
                OrigamiTopBar(
                    title = origamiUiString(OrigamiUiString.NEW_MACHINE),
                    navigation = if (busy) null else TopBarNavigation.CANCEL,
                    onNavigate = onCancel,
                    windowInsets = if (dialog) WindowInsets(0) else TopAppBarDefaults.windowInsets,
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = Color.Transparent),
                    actions = {
                        if (!busy) TextButton(onClick = create, enabled = canCreate,
                            modifier = Modifier.padding(end = 8.dp).testTag("setup-create")) {
                            Text(origamiUiString(OrigamiUiString.CREATE))
                        }
                    },
                )
                if (busy) {
                    Column(Modifier.fillMaxWidth().weight(1f).padding(24.dp), verticalArrangement = Arrangement.Center,
                        horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(origamiTransferLabel(OrigamiTransferLabel.CREATING_MACHINE), style = MaterialTheme.typography.titleLarge,
                            textAlign = TextAlign.Center)
                        Spacer(Modifier.height(24.dp))
                        if (progress == null) LinearProgressIndicator(Modifier.widthIn(max = 360.dp).fillMaxWidth())
                        else LinearProgressIndicator(progress = { progress.coerceIn(0f, 1f) }, modifier = Modifier.widthIn(max = 360.dp).fillMaxWidth())
                        if (message != null) Text(message, modifier = Modifier.padding(top = 16.dp).testTag("setup-progress"),
                            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center)
                        Spacer(Modifier.height(24.dp))
                        OutlinedButton(onClick = onCancel) { Text(origamiUiString(OrigamiUiString.CANCEL)) }
                    }
                } else {
                    Column(Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(horizontal = 24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        if (message != null) {
                            Surface(color = MaterialTheme.colorScheme.errorContainer, contentColor = MaterialTheme.colorScheme.onErrorContainer,
                                shape = MaterialTheme.shapes.medium, modifier = Modifier.fillMaxWidth()) {
                                Column(Modifier.padding(16.dp)) {
                                    Text(message, modifier = Modifier.testTag("setup-error"))
                                    retryCreation?.let { retry ->
                                        TextButton(onClick = retry, modifier = Modifier.align(Alignment.End)) {
                                            Text(origamiUiString(OrigamiUiString.START_AGAIN))
                                        }
                                    }
                                }
                            }
                        }
                        SetupSection(origamiUiString(OrigamiUiString.MACHINE))
                        val engines = offerings.map { it.engine }.distinct()
                        if (catalogueError == null && !loading && engines.size > 1) {
                            EnginePicker(origamiUiString(OrigamiUiString.ENGINE), selected?.engine.orEmpty(), engines) { engine ->
                                offerings.firstOrNull { it.engine == engine }?.let(::selectOffering)
                            }
                        }
                        val models = offerings.filter { selected == null || it.engine == selected.engine }
                        if (loading) {
                            Text(origamiLibraryLabel(OrigamiLibraryLabel.LOADING_MACHINES), color = MaterialTheme.colorScheme.onSurfaceVariant)
                            LinearProgressIndicator(Modifier.fillMaxWidth())
                        } else if (catalogueError != null) {
                            Text(catalogueError, color = MaterialTheme.colorScheme.error)
                            TextButton(onClick = onRetry) { Text(origamiUiString(OrigamiUiString.CHECK_AGAIN)) }
                        } else if (models.isEmpty()) {
                            Text(origamiAndroidError(OrigamiAndroidError.NO_SUPPORTED_MACHINES_ARE_AVAILABLE))
                        } else {
                            OfferingPicker(selected, models, offeringAdmissions, ::selectOffering)
                            if (offeringAdmissions == null) {
                                selected?.let { Text(origamiMib(it.memoryDefaultMib), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                            }
                        }
                        if (offeringAdmissions != null && selected != null) {
                            val selectedMemoryProblem = selectedAdmissions
                                .firstOrNull { it.memoryPerNodeMib == selectedMemory }
                                ?.takeUnless { it.allowed }
                                ?.problem
                            SetupPicker(
                                settingText(OrigamiUiString.MEMORY_PER_NODE),
                                selectedMemory?.let { origamiMib(it) }.orEmpty(),
                                selectedAdmissions.map { memory ->
                                    SettingOption(memory.memoryPerNodeMib, origamiMib(memory.memoryPerNodeMib), memory.allowed, memory.problem)
                                },
                                enabled = selectedAdmissions.size > 1,
                                isError = selectedMemoryProblem != null,
                                onSelect = ::changeMemoryPerNode,
                            )
                            selectedMemoryProblem?.let {
                                Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall,
                                    modifier = Modifier.testTag("setup-memory-error"))
                            }
                        }
                        OutlinedTextField(value = name, onValueChange = {
                            onName(it)
                            onValidateName?.invoke(it)
                        }, label = { Text(origamiUiString(OrigamiUiString.NAME)) }, singleLine = true, isError = nameProblem != null,
                            modifier = Modifier.fillMaxWidth().testTag("setup-name"))
                        nameProblem?.let {
                            Text(it, Modifier.padding(start = 16.dp).testTag("setup-name-error"),
                                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                        }
                        SetupSection(origamiUiString(OrigamiUiString.DISK))
                        selectedDiskProblem?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("setup-disk-error")) }
                        if (ready?.loading == true) {
                            Text(origamiLibraryLabel(OrigamiLibraryLabel.LOADING_MACHINES), color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        ready?.error?.let { problem ->
                            Text(problem, color = MaterialTheme.colorScheme.error)
                            TextButton(onClick = onReadyRetry) { Text(origamiUiString(OrigamiUiString.CHECK_AGAIN)) }
                        }
                        val options = origamiDiskOptions(!ready?.disks.isNullOrEmpty()).filter {
                            it.choice == OrigamiDiskChoice.READY || it.choice == OrigamiDiskChoice.IMAGE ||
                                (it.choice == OrigamiDiskChoice.NO_DISK && onDiskChoice != null)
                        }
                        Card(Modifier.fillMaxWidth().selectableGroup(),
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                            options.forEach { option ->
                                val chosen = option.choice == selectedDiskChoice
                                OrigamiListItem(
                                    modifier = Modifier.selectable(selected = chosen, role = Role.RadioButton,
                                        onClick = { chooseDisk(option.choice) }),
                                    leadingContent = { RadioButton(selected = chosen, onClick = null) },
                                    headlineContent = { Text(option.title) },
                                    supportingContent = {
                                        Column {
                                            Text(option.caption)
                                            if (option.recommended) Text(origamiUiString(OrigamiUiString.RECOMMENDED),
                                                style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
                                        }
                                    },
                                )
                            }
                        }
                        if (selectedDiskChoice == OrigamiDiskChoice.READY) {
                            if (ready != null && ready.disks.isNotEmpty()) {
                                ReadyDiskPicker(ready.selected, ready.disks, onReadyDisk)
                            }
                        }
                        if (selectedDiskChoice == OrigamiDiskChoice.IMAGE) {
                            val selectedImageName = externalDiskName?.takeIf { it.isNotBlank() }
                                ?: disk?.let { setupMediaName(diskName, disk.lastPathSegment, origamiTransferLabel(OrigamiTransferLabel.DISK_SELECTED)) }
                            FileChoice(selectedImageName, R.drawable.ic_hard_drive,
                                origamiTransferLabel(if (disk == null && externalDiskName == null) OrigamiTransferLabel.CHOOSE_DISK else OrigamiTransferLabel.CHANGE_DISK),
                                onDisk)
                            Text(origamiTransferLabel(OrigamiTransferLabel.THE_ORIGINAL_FILES_STAY_UNCHANGED), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        if (needsProm || firmwareProblem != null) {
                            SetupSection(origamiTransferLabel(OrigamiTransferLabel.FIRMWARE))
                            if (needsProm) FileChoice(
                                prom?.let { setupMediaName(promName, prom.lastPathSegment, origamiTransferLabel(OrigamiTransferLabel.ROM_SELECTED)) },
                                R.drawable.ic_memory,
                                origamiTransferLabel(if (prom == null) OrigamiTransferLabel.CHOOSE_ROM else OrigamiTransferLabel.CHANGE_ROM),
                                onProm,
                            )
                            firmwareProblem?.let {
                                Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("setup-firmware-error"))
                            }
                        }
                        TextButton(onClick = { advanced = !advanced }, modifier = Modifier.testTag("setup-advanced")) {
                            Text(settingText(OrigamiUiString.ADVANCED))
                            Spacer(Modifier.width(ButtonDefaults.IconSpacing))
                            Icon(rememberVectorPainter(if (advanced) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown), null,
                                Modifier.size(ButtonDefaults.IconSize))
                        }
                        if (advanced) {
                            SettingChoice(
                                settingText(OrigamiUiString.MACHINE_ID),
                                if (currentIdentity.mode == AndroidIdentityMode.AUTOMATIC) origamiSettingsLabel(OrigamiSettingsLabel.DEFAULT) else settingText(OrigamiUiString.CUSTOM),
                                listOf(
                                    SettingOption(AndroidIdentityMode.AUTOMATIC, origamiSettingsLabel(OrigamiSettingsLabel.DEFAULT)),
                                    SettingOption(AndroidIdentityMode.MANUAL, settingText(OrigamiUiString.CUSTOM)),
                                ), true,
                            ) { mode ->
                                changeIdentity(currentIdentity.copy(mode = mode, id = if (mode == AndroidIdentityMode.AUTOMATIC) "" else currentIdentity.id))
                            }
                            if (currentIdentity.mode == AndroidIdentityMode.MANUAL) {
                                OutlinedTextField(
                                    currentIdentity.id,
                                    { changeIdentity(currentIdentity.copy(id = it)) },
                                    label = { Text(settingText(OrigamiUiString.MACHINE_ID_RANGE)) },
                                    singleLine = true,
                                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                                    modifier = Modifier.fillMaxWidth().testTag("setup-machine-id"),
                                )
                                identityCaption?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                                if (identityPreview?.problemField == OrigamiIdentityField.ID) IdentityProblem(identityProblem)
                            } else {
                                identityPreview?.let { preview ->
                                    SettingValue(settingText(OrigamiUiString.MACHINE_ID), preview.emuId.toString())
                                    if (preview.mac.isNotBlank()) SettingValue(settingText(OrigamiUiString.ETHERNET_ADDRESS), preview.mac)
                                }
                                identityCaption?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                                if (identityPreview?.problemField == OrigamiIdentityField.ID) IdentityProblem(identityProblem)
                            }
                            if (currentIdentity.mode == AndroidIdentityMode.MANUAL) {
                                SettingChoice(
                                    settingText(OrigamiUiString.ETHERNET_ADDRESS),
                                    if (currentIdentity.addressMode == AndroidAddressMode.FROM_ID) settingText(OrigamiUiString.FROM_THE_MACHINE_ID) else settingText(OrigamiUiString.CUSTOM),
                                    listOf(
                                        SettingOption(AndroidAddressMode.FROM_ID, settingText(OrigamiUiString.FROM_THE_MACHINE_ID)),
                                        SettingOption(AndroidAddressMode.CUSTOM, settingText(OrigamiUiString.CUSTOM)),
                                    ), true,
                                ) { mode -> changeIdentity(currentIdentity.copy(addressMode = mode, address = if (mode == AndroidAddressMode.FROM_ID) "" else currentIdentity.address)) }
                                if (currentIdentity.addressMode == AndroidAddressMode.CUSTOM) {
                                    OutlinedTextField(
                                        currentIdentity.address,
                                        { changeIdentity(currentIdentity.copy(address = it)) },
                                        label = { Text(settingText(OrigamiUiString.ETHERNET_ADDRESS)) },
                                        singleLine = true,
                                        modifier = Modifier.fillMaxWidth().testTag("setup-ethernet-address"),
                                    )
                                    if (identityPreview?.problemField == OrigamiIdentityField.ADDRESS) IdentityProblem(identityProblem)
                                } else {
                                    identityPreview?.takeIf { it.mac.isNotBlank() }?.let {
                                        SettingValue(settingText(OrigamiUiString.ETHERNET_ADDRESS), it.mac)
                                    }
                                    if (identityPreview?.problemField == OrigamiIdentityField.ADDRESS) IdentityProblem(identityProblem)
                                }
                            }
                            if (identityPreview?.problemField == null) IdentityProblem(identityProblem)
                        }
                        Spacer(Modifier.height(24.dp))
                    }
                }
            }
        }
    }
}

@Composable
private fun IdentityProblem(problem: String?) {
    problem?.let {
        Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("setup-identity-error"))
    }
}

@Composable
private fun SetupSection(text: String) {
    Text(text, Modifier.padding(top = 8.dp).semantics { heading() }, style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary)
}

/** A chosen file, or none yet, with the button that picks it. */
@Composable
private fun FileChoice(name: String?, @DrawableRes icon: Int, buttonLabel: String, onChoose: () -> Unit) {
    if (name == null) {
        // Nothing chosen yet: only the way to choose, not an empty slot.
        FilledTonalButton(onClick = onChoose, contentPadding = ButtonDefaults.ButtonWithIconContentPadding) {
            ButtonIcon(icon)
            Text(buttonLabel)
        }
        return
    }
    OutlinedCard(Modifier.fillMaxWidth()) {
        Row(Modifier.padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(icon), null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(name, Modifier.weight(1f).padding(horizontal = 16.dp), maxLines = 2, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodyLarge)
            FilledTonalButton(onClick = onChoose) { Text(buttonLabel) }
        }
    }
}

/** An M3 exposed dropdown: a read-only field that opens its options. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun <T> SetupPicker(
    label: String?,
    value: String,
    options: List<SettingOption<T>>,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    isError: Boolean = false,
    onSelect: (T) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    ExposedDropdownMenuBox(expanded = expanded && enabled, onExpandedChange = { if (enabled) expanded = it }) {
        OutlinedTextField(
            value = value, onValueChange = {}, readOnly = true, enabled = enabled, isError = isError,
            label = label?.let { { Text(it) } }, singleLine = true,
            trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = expanded) },
            modifier = modifier.fillMaxWidth().menuAnchor(MenuAnchorType.PrimaryNotEditable, enabled),
        )
        ExposedDropdownMenu(expanded = expanded && enabled, onDismissRequest = { expanded = false }) {
            options.forEach { option ->
                DropdownMenuItem(
                    enabled = option.enabled,
                    text = {
                        Column(Modifier.padding(vertical = 4.dp)) {
                            Text(option.label)
                            option.detail?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
                        }
                    },
                    onClick = { expanded = false; onSelect(option.value) },
                    contentPadding = ExposedDropdownMenuDefaults.ItemContentPadding,
                )
            }
        }
    }
}

@Composable
private fun EnginePicker(label: String, selected: String, engines: List<String>, onSelect: (String) -> Unit) =
    SetupPicker(label, selected.takeIf { it.isNotEmpty() }?.let(::origamiEngineName).orEmpty(),
        engines.map { SettingOption(it, origamiEngineName(it)) }, onSelect = onSelect)

@Composable
private fun OfferingPicker(
    selected: OrigamiOffering?,
    offerings: List<OrigamiOffering>,
    admissions: List<OrigamiAndroidOffering>?,
    onSelect: (OrigamiOffering) -> Unit,
) {
    SetupPicker(
        origamiUiString(OrigamiUiString.MODEL), selected?.label.orEmpty(),
        offerings.map { offering ->
            val memory = admissions?.firstOrNull {
                it.offering.id == offering.id && it.offering.engine == offering.engine
            }?.memory
            val enabled = admissions == null || memory?.any { it.allowed } == true
            val problem = if (enabled) null else memory?.firstNotNullOfOrNull { it.problem }
                ?: origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE)
            SettingOption(offering, origamiModelWithMemory(offering.label, offering.memoryDefaultMib), enabled, problem)
        },
        Modifier.testTag("setup-model"),
        onSelect = onSelect,
    )
}

@Composable
private fun ReadyDiskPicker(selected: OrigamiReadyDisk?, disks: List<OrigamiReadyDisk>, onSelect: (String) -> Unit) {
    // The Disk section heading already names this field.
    SetupPicker(
        null, selected?.label.orEmpty(),
        disks.map { SettingOption(it.name, it.label) },
        Modifier.testTag("setup-ready-disk"),
        onSelect = onSelect,
    )
}
