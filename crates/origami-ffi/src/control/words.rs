//! The words the apps show: the shared string tables and the formatted sentences.

use super::*;

// Words the apps show in the same places, by name; the core owns the text.
mirror!(
    OrigamiUiString,
    f::UiString,
    AboutOrigami,
    Acknowledgements,
    ActualSize,
    Add,
    AddACable,
    BootProm,
    ChooseTheBootProm,
    AddADiskImage,
    AddAModule,
    AddAPackage,
    AddAPackage2,
    AddAPortForward,
    Address,
    AddressForSharedFolders,
    Advanced,
    Artwork,
    Back,
    Bridged,
    BuiltOn,
    CableFrom,
    CableTo,
    Cables,
    Cancel,
    CancelInstall,
    CancelQuit,
    CancelStart,
    CaptureMouse,
    CaptureOnClick,
    ChangeCd,
    ChangeModule,
    CheckAgain,
    CheckNow,
    CheckThoroughlyAlsoReadsThe,
    Choose,
    ChooseAnImage,
    ChooseFile,
    ChooseFolder,
    ChooseTheFolderThatHoldsYourMachines,
    Close,
    CommandLine,
    Console,
    ConsoleInNewWindow,
    ConsoleSerialLine,
    Continue,
    Copied,
    Copy,
    CopyReport,
    CopyVersionInformation,
    Cores,
    Cpu,
    CpuLoad,
    CpuUse,
    Create,
    Custom,
    Delete,
    Detach,
    Diagnostics,
    Disk,
    DiskSize,
    DiskSizeGb,
    Done,
    Download,
    DownloadThem,
    DownloadedDisks,
    DrawsThisMachinesGraphicsOnYourGpu,
    Drives,
    Eject,
    EmulatedCpusOnly,
    Engine,
    EraseThisDiskAndInstall,
    EthernetAddress,
    Fit,
    Folder,
    FollowMyMouse,
    ForceQuitInstead,
    FromTheMachineId,
    FullScreen,
    Gb,
    General,
    GpuAcceleratedGraphics,
    Graphics,
    GuestPort,
    HostPort,
    HowShouldChangesBeKept,
    HowToSetThisUp,
    IFixedItAtInst,
    Input,
    InsertACdImage,
    Install,
    InstallIrix,
    InstallIrixAfterCreating,
    InternetThroughThisComputer,
    InternetThroughThisDevice,
    KeepRunning,
    KeyboardShortcuts,
    LessThanATenthOfACore,
    Licences,
    Logs,
    Machine,
    MachineFolder,
    MachineId,
    MachineIdRange,
    Machines,
    MemoryPerNode,
    Mode,
    Model,
    ModuleLocation,
    Modules,
    More,
    Mute,
    Name,
    NameInIrix,
    NeedsAnInternetConnection,
    NeedsUpgrade,
    Network,
    NewMachine,
    NewMachineFromThisDisk,
    NoDownloadedDisks,
    Nodes,
    Ok,
    OpenInNewWindow,
    OpenTheMainMenu,
    Origami,
    PackagesToInstallOnePerLine,
    Pause,
    Photographs,
    Pointer,
    PortForwards,
    PowerOff,
    PowerOffToChangeHardwareSettings,
    PoweringOff,
    Preferences,
    Processor,
    ProcessorAndMemory,
    ProcessorsOnEachNodeBoard,
    ProcessorsPerNode,
    QuitAndLeaveRunning,
    Reading,
    Recommended,
    Remove,
    Reset,
    Resets,
    Restart,
    Resume,
    RunTheseAsRootIn,
    Save,
    Screen,
    Screenshot,
    SearchComponentsAndLicences,
    Seen,
    SelectAMachineFirst,
    SetTheAddressInNetwork,
    Settings,
    ShareAFolder,
    SharedFolders,
    ShowConsole,
    ShowDetails,
    ShowLogs,
    ShowMachine,
    ShowOrHideTheEmulated,
    ShowOrHideTheLibrary,
    ShowScreen,
    ShowingTheConsole,
    ShowingTheScreen,
    SourceAFileOrAn,
    Start,
    StartAgain,
    StartOver,
    StartWithStandIns,
    CopyTheDisks,
    CopyTheDisksAndMove,
    Started,
    StartingUpTheSystem,
    StartupFirmware,
    StartupMessagesOn,
    StopSharing,
    Storage,
    Thanks,
    TheConsoleUsesThisLine,
    TheMachinePausedBecauseTheresNo,
    TheMachineStopped,
    ThisComputer,
    ThisMachineHasNoCdDrive,
    ThisMachineHasNoScreen,
    ThisMachineIsRunningHardware,
    TwoTimes,
    TypeIt,
    TypeLabel,
    Unmute,
    Upgrade,
    UseDiscsIAlreadyHave,
    UseTheStandardCables,
    UseThisAddressInstead,
    Versions,
    WatchFor,
    WhereShouldTheDiscsComeFrom,
    WhereShouldTheDiskLive
);

#[uniffi::export]
pub fn origami_ui_string(id: OrigamiUiString) -> String {
    f::UiString::from(id).text().to_string()
}

// Key names for the on-screen keyboard and the console key row.
#[cfg(target_os = "android")]
mirror!(
    OrigamiKeyName,
    f::KeyName,
    Esc,
    Tab,
    Enter,
    Control,
    Alt,
    Shift,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    ArrowLeft,
    ArrowUp,
    ArrowDown,
    ArrowRight,
    CtrlC,
    MoreKeys
);

#[cfg(target_os = "android")]
/// What the key's cap says.
#[uniffi::export]
pub fn origami_key_cap(id: OrigamiKeyName) -> String {
    f::KeyName::from(id).cap().to_string()
}

#[cfg(target_os = "android")]
/// What a screen reader says for the key.
#[uniffi::export]
pub fn origami_key_spoken(id: OrigamiKeyName) -> String {
    f::KeyName::from(id).spoken().to_string()
}

// What the Android app says when something went wrong or cannot be done.
#[cfg(target_os = "android")]
mirror!(
    OrigamiAndroidError,
    f::AndroidError,
    AnImportIsAlreadyInProgress,
    AudioFocusWasDenied,
    AudioOutputControlFailed,
    ConsoleInputIsFullTryAgain,
    ConsoleInputStoppedSomeTextWas,
    ChooseARawCdImage,
    CouldNotChangeTheCd,
    CouldNotCreateTheMachine,
    CouldNotFindTheCdDrive,
    CouldNotLoadCdSettings,
    CouldNotLoadDiagnostics,
    CouldNotLoadMachineSettings,
    CouldNotLoadNetworkSettings,
    CouldNotLoadTheMachineLibrary,
    CouldNotOpenTheMachineScreen,
    CouldNotOpenTheMachineService,
    CouldNotOpenTheSelectedFile,
    CouldNotOpenTheSerialConsole,
    CouldNotPrepareTheMachine,
    CouldNotPrepareTheMediaImport,
    CouldNotReadTheSelectedFile,
    CouldNotReadTheSelectedFolder,
    CouldNotSaveMachineSettings,
    CouldNotSaveNetworkSettings,
    CouldNotSaveTheScreenshot,
    CouldNotSendInputToTheMachine,
    CouldNotTransferTheMachine,
    CouldNotUseThatFolderName,
    CouldNotWriteToTheSelectedDestination,
    FinishOrDiscardTheCopiedFile,
    FinishTheCurrentTransferFirst,
    NeedsMoreMemoryThanThisDeviceHas,
    NoSupportedMachinesAreAvailable,
    NotEnoughFreeSpace,
    OpenOneFileAtATime,
    OrigamiCouldntCheckTheMemoryAvailable,
    OrigamiDoesntHavePermissionToRead,
    OutboundNetworkingIsUnavailableForThisMachine,
    PowerOffTheMachineToChange,
    TextIsTooLongSendSmallerParts,
    TheCdIsAlreadyAttached,
    TheCopiedFileIsNoLonger,
    TheExportStoppedButTheIncomplete,
    TheFileEndedEarly,
    TheFileIsLongerThanReported,
    TheHardwareDisplayIsUnavailable,
    TheMachinesSettingsChangedWhileOrigami,
    TheScreenshotWasSavedButNo,
    TheSelectedArchiveIsInvalid,
    TheSelectedFileIsTooLarge,
    TheTemporaryTransferFilesCouldNot,
    ThisMachineIsntSupportedOnAndroid,
    ThisPictureSizeIsNotSupported,
    WaitForTheCurrentCdChange
);

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_android_error(id: OrigamiAndroidError) -> String {
    f::AndroidError::from(id).text().to_string()
}

// Words on the Android library screen.
#[cfg(target_os = "android")]
mirror!(
    OrigamiLibraryLabel,
    f::LibraryLabel,
    ChooseANetworkMode,
    Export,
    ImportAMachine,
    LoadingMachines,
    LoadingNetworkSettings,
    MachineDetails,
    MoreOptions,
    NotFound,
    RunningMachines,
    Show
);

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_library_label(id: OrigamiLibraryLabel) -> String {
    f::LibraryLabel::from(id).text().to_string()
}

// Words on the Android guest and console screens.
#[cfg(target_os = "android")]
mirror!(
    OrigamiGuestLabel,
    f::GuestLabel,
    ConnectingToTheScreen,
    DecreaseTextSize,
    DirectTouch,
    ExitFullScreen,
    HideKeyboard,
    IncreaseTextSize,
    Left,
    LeftMouseButton,
    Middle,
    MiddleMouseButton,
    MoveSelectionEnd,
    MoveSelectionStart,
    ResizeConsolePanel,
    Retry,
    Right,
    RightMouseButton,
    ScreenReady,
    ShowKeyboard,
    TextToType,
    Trackpad,
    TypeText
);

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_guest_label(id: OrigamiGuestLabel) -> String {
    f::GuestLabel::from(id).text().to_string()
}

// Words on the Android settings and preferences screens.
#[cfg(target_os = "android")]
mirror!(
    OrigamiSettingsLabel,
    f::SettingsLabel,
    Allow,
    Default,
    DetachDrive,
    ExtraKeysWithAHardwareKeyboard,
    FreeOnThisDevice,
    InTheBackground,
    LocalNetworkAccessIsOffIrix,
    ManageStorage,
    NoDrivesAttached,
    NoGraphicsConfigured,
    Notifications,
    OpenOrigamiInFilesToAdd,
    Touch,
    TurnOn,
    UseCpuCopiesForNewSessions,
    UsedByDownloads,
    UsedByMachines
);

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_settings_label(id: OrigamiSettingsLabel) -> String {
    f::SettingsLabel::from(id).text().to_string()
}

// Words for importing, exporting and attaching media on Android.
#[cfg(target_os = "android")]
mirror!(
    OrigamiTransferLabel,
    f::TransferLabel,
    AddingDisk,
    Cancelling,
    Cd,
    ChangeDisk,
    ChangeRom,
    CheckingDownloadedDisks,
    ChooseAnOrigamiMachineFolderDisk,
    ChooseDisk,
    ChooseRom,
    CopyingTheDisks,
    CreatingMachine,
    DiskSelected,
    ExportingMachine,
    FileCopied,
    Finishing,
    Firmware,
    ImportingCd,
    ImportingMachine,
    InsertAsCd,
    RepairingDisk,
    RepairingFirmware,
    RomSelected,
    SelectedFile,
    TheOriginalFilesStayUnchanged
);

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_transfer_label(id: OrigamiTransferLabel) -> String {
    f::TransferLabel::from(id).text().to_string()
}

// Words on the Android device diagnostics rows.
#[cfg(target_os = "android")]
mirror!(
    OrigamiDiagnosticsLabel,
    f::DiagnosticsLabel,
    AndroidApi,
    AndroidBuild,
    AppVersion,
    CpuCopiedPixelBytes,
    CpuPixelsCopied,
    Device,
    DeviceAbis,
    DisplayCounters,
    DisplayLines,
    DisplayPath,
    Frames,
    GpuImportRequested,
    GpuImportRequestedAndCpuPixelsCopied,
    Guest,
    GuestState,
    ImportedLines,
    InstalledApkSha256,
    KernelArchitecture,
    PageSize,
    ProcessBitness,
    Unavailable
);

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_diagnostics_label(id: OrigamiDiagnosticsLabel) -> String {
    f::DiagnosticsLabel::from(id).text().to_string()
}

// Words in Android dialogs, notices and notifications.
#[cfg(target_os = "android")]
mirror!(
    OrigamiAlertText,
    f::AlertText,
    AndroidShowsANotificationWhileA,
    DiscardThisMachine,
    DownloadRequiredFilesOverMobileData,
    IrixCanUseTheInternetWithout,
    IrixKeepsTheEmulatedProcessorsBusy,
    LetMachinesReachYourLocalNetwork,
    MachinesUseALotOfPower,
    ManageSharedFoldersInOrigami,
    NotNow,
    NotificationsAreOffForOrigami,
    PowerOffThisMachine,
    SavedToPicturesOrigami,
    ShowRunningMachinesInNotifications,
    ShowsEachMachineWhileItRuns,
    StorageAlmostFull,
    TurnThePhoneSidewaysForA
);

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_alert_text(id: OrigamiAlertText) -> String {
    f::AlertText::from(id).text().to_string()
}

// Words that carry one fact from the caller, filled in the core so no app writes a placeholder.
#[cfg(target_os = "android")]
/// Android closing a running machine, in the machine's name.
#[uniffi::export]
pub fn origami_android_closed_origami(name: String) -> String {
    f::android_closed_origami(&name)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_battery_low(name: String) -> String {
    f::battery_low(&name)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_close_other_apps(name: String) -> String {
    f::close_other_apps(&name)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_device_is_hot(name: String) -> String {
    f::device_is_hot(&name)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_exported(name: String) -> String {
    f::exported(&name)
}

#[cfg(target_os = "android")]
/// `free` is the amount, such as `120 MB`.
#[uniffi::export]
pub fn origami_free_left(free: String) -> String {
    f::free_left(&free)
}

#[cfg(target_os = "android")]
/// `key` is the key's spoken name.
#[uniffi::export]
pub fn origami_key_locked(key: String) -> String {
    f::key_locked(&key)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_key_on(key: String) -> String {
    f::key_on(&key)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_machine_ready(name: String) -> String {
    f::machine_ready(&name)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_machines_running(count: u32) -> String {
    f::machines_running(count)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_not_enough_memory(name: String) -> String {
    f::not_enough_memory(&name)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_paused_to_cool(name: String) -> String {
    f::paused_to_cool(&name)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_screen_name(name: String) -> String {
    f::screen_name(&name)
}

#[cfg(target_os = "android")]
/// `status` is the reason the screen gave, already worded.
#[uniffi::export]
pub fn origami_screen_stopped(status: String) -> String {
    f::screen_stopped(&status)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_screenshot_file_name(name: String, date: String, time: String) -> String {
    f::screenshot_file_name(&name, &date, &time)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_stopped_by_android(name: String) -> String {
    f::stopped_by_android(&name)
}

#[cfg(target_os = "android")]
/// A memory size, such as `512 MiB`.
#[uniffi::export]
pub fn origami_mib(size: u32) -> String {
    f::mib(size)
}

#[cfg(target_os = "android")]
/// An engine's display name, such as `QEMU (Origami)`, as the desktop pickers list it.
#[uniffi::export]
pub fn origami_engine_name(id: String) -> String {
    f::engine_name(&id)
}

#[cfg(target_os = "android")]
/// A model with its default memory, as the New Machine picker lists it.
#[uniffi::export]
pub fn origami_model_with_memory(label: String, size: u32) -> String {
    f::model_with_memory(&label, size)
}

#[cfg(target_os = "android")]
/// A port forward in one line, such as `TCP 8080 → 80`.
#[uniffi::export]
pub fn origami_port_forward_summary(protocol: String, host_port: u16, guest_port: u16) -> String {
    f::port_forward_summary(&protocol, host_port, guest_port)
}

#[cfg(target_os = "android")]
/// A title that heads a row of values.
#[uniffi::export]
pub fn origami_title_with_colon(title: String) -> String {
    f::title_with_colon(&title)
}

#[cfg(target_os = "android")]
/// A title and what it says, read together.
#[uniffi::export]
pub fn origami_title_and_value(title: String, value: String) -> String {
    f::title_and_value(&title, &value)
}

#[cfg(target_os = "android")]
/// The cap of function key `number` (1 to 12).
#[uniffi::export]
pub fn origami_function_key(number: u8) -> String {
    f::function_key(number)
}

/// The About version line, such as `Version 0.6.2`.
#[uniffi::export]
pub fn origami_version_line(version: String) -> String {
    f::version_line(&version)
}

/// The pointer status line, such as `Follows mouse`.
#[uniffi::export]
pub fn origami_pointer_status(follows: bool, captured: bool) -> String {
    f::pointer_status(follows, captured).to_string()
}

/// A byte count as the apps show it, such as `3.3 GB`.
#[uniffi::export]
pub fn origami_size_label(bytes: u64) -> String {
    f::size_label(bytes)
}

#[cfg(target_os = "android")]
#[uniffi::export]
pub fn origami_typed_text_problem(text: String) -> Option<String> {
    f::typed_text_problem(&text)
}
