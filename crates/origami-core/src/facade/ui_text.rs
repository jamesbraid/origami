//! Words the apps show, asked for by variant so they cannot drift. `UiString` is
//! shared; Android-only words sit in topic enums to stay under UniFFI's variant limit.

/// Defines a string enum from one list of variants and their text.
macro_rules! ui_strings {
    ($name:ident, $($variant:ident => $text:expr,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            $($variant),*
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            pub fn text(self) -> &'static str {
                match self {
                    $($name::$variant => $text),*
                }
            }
        }
    };
}

/// Defines key names: what a key's cap says, and what a screen reader says for it.
macro_rules! key_names {
    ($name:ident, $($variant:ident => ($cap:expr, $spoken:expr),)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            $($variant),*
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            pub fn cap(self) -> &'static str {
                match self {
                    $($name::$variant => $cap),*
                }
            }

            pub fn spoken(self) -> &'static str {
                match self {
                    $($name::$variant => $spoken),*
                }
            }
        }
    };
}

ui_strings! {
    UiString,
    AboutOrigami => "About Origami",
    Acknowledgements => "Acknowledgements",
    ActualSize => "Actual size",
    Add => "Add",
    AddACable => "Add a cable",
    BootProm => "Boot PROM",
    ChooseTheBootProm => "Choose the boot PROM",
    AddADiskImage => "Add a disk image…",
    AddAModule => "Add a module",
    AddAPackage => "Add a package",
    AddAPackage2 => "Add a package…",
    AddAPortForward => "Add a port forward…",
    Address => "Address",
    AddressForSharedFolders => "Address for shared folders",
    Advanced => "Advanced",
    Artwork => "Artwork",
    Back => "Back",
    Bridged => "Bridged",
    BuiltOn => "Built on",
    CableFrom => "From",
    CableTo => "To",
    Cables => "Cables",
    Cancel => "Cancel",
    CancelInstall => "Cancel install",
    CancelQuit => "Cancel quit",
    CancelStart => "Cancel start",
    CaptureMouse => "Capture mouse",
    CaptureOnClick => "Capture on click",
    ChangeCd => "Change CD",
    ChangeModule => "Change module",
    CheckAgain => "Check again",
    CheckNow => "Check now",
    CheckThoroughlyAlsoReadsThe => "Check thoroughly (also reads the downloaded discs)",
    Choose => "Choose…",
    ChooseAnImage => "Choose an image…",
    ChooseFile => "Choose file…",
    ChooseFolder => "Choose folder…",
    ChooseTheFolderThatHoldsYourMachines => "Choose the folder that holds your machines",
    Close => "Close",
    CommandLine => "Command line",
    Console => "Console",
    ConsoleInNewWindow => "Console in new window",
    ConsoleSerialLine => "Console serial line",
    Continue => "Continue",
    Copied => "Copied",
    Copy => "Copy",
    CopyReport => "Copy report",
    CopyVersionInformation => "Copy version information",
    Cores => "cores",
    Cpu => "CPU",
    CpuLoad => "CPU load",
    CpuUse => "CPU use",
    Create => "Create",
    Custom => "Custom",
    Delete => "Delete",
    Detach => "Detach",
    Diagnostics => "Diagnostics",
    Disk => "Disk",
    DiskSize => "Disk size",
    DiskSizeGb => "Disk size (GB)",
    Done => "Done",
    Download => "Download",
    DownloadThem => "Download them",
    DownloadedDisks => "Downloaded disks",
    DrawsThisMachinesGraphicsOnYourGpu => "Draws this machine's 3D graphics on your computer's GPU. Takes effect at the next start.",
    Drives => "Drives",
    Eject => "Eject",
    EmulatedCpusOnly => "emulated CPUs only",
    Engine => "Engine",
    EraseThisDiskAndInstall => "Erase this disk and install onto it",
    EthernetAddress => "Ethernet address",
    Fit => "Fit",
    Folder => "Folder",
    FollowMyMouse => "Follow my mouse",
    ForceQuitInstead => "Force quit instead",
    FromTheMachineId => "From the machine ID",
    FullScreen => "Full screen",
    Gb => "GB",
    General => "General",
    GpuAcceleratedGraphics => "GPU-accelerated graphics",
    Graphics => "Graphics",
    GuestPort => "Guest port",
    HostPort => "Host port",
    HowShouldChangesBeKept => "How should changes be kept?",
    HowToSetThisUp => "How to set this up",
    IFixedItAtInst => "I fixed it at Inst>",
    Input => "Input",
    InsertACdImage => "Insert a CD image…",
    Install => "Install",
    InstallIrix => "Install IRIX",
    InstallIrixAfterCreating => "Install IRIX after creating",
    InternetThroughThisComputer => "Internet through this computer.",
    InternetThroughThisDevice => "Internet through this device.",
    KeepRunning => "Keep running",
    KeyboardShortcuts => "Keyboard shortcuts",
    LessThanATenthOfACore => "less than 0.1 cores",
    Licences => "Licences",
    Logs => "Logs",
    Machine => "Machine",
    MachineFolder => "Machine folder",
    MachineId => "Machine ID",
    MachineIdRange => "Machine ID (1 to 2999)",
    Machines => "Machines",
    MemoryPerNode => "Memory per node",
    Mode => "Mode",
    Model => "Model",
    ModuleLocation => "Location, such as 001c04",
    Modules => "Modules",
    More => "More",
    Mute => "Mute",
    Name => "Name",
    NameInIrix => "Name in IRIX",
    NeedsAnInternetConnection => "Needs an internet connection until the install ends.",
    NeedsUpgrade => "Needs upgrade",
    Network => "Network",
    NewMachine => "New machine",
    NewMachineFromThisDisk => "New machine from this disk",
    NoDownloadedDisks => "No downloaded disks",
    Nodes => "Nodes",
    Ok => "OK",
    OpenInNewWindow => "Open in new window",
    OpenTheMainMenu => "Open the main menu",
    Origami => "Origami",
    PackagesToInstallOnePerLine => "Packages to install, one per line",
    Pause => "Pause",
    Photographs => "Photographs",
    Pointer => "Pointer",
    PortForwards => "Port forwards",
    PowerOff => "Power off",
    PowerOffToChangeHardwareSettings => "Power off to change hardware settings.",
    PoweringOff => "Powering off",
    Preferences => "Preferences",
    Processor => "Processor",
    ProcessorAndMemory => "Processor & memory",
    ProcessorsOnEachNodeBoard => "Processors on each node board, such as 4,4",
    ProcessorsPerNode => "Processors per node",
    QuitAndLeaveRunning => "Quit and leave running",
    Reading => "Reading…",
    Recommended => "Recommended",
    Remove => "Remove",
    Reset => "Reset",
    Resets => "Resets",
    Restart => "Restart",
    Resume => "Resume",
    RunTheseAsRootIn => "Run these as root in IRIX once it is up with nfs.sw.nfs installed. Files you write land on this computer as you.",
    Save => "Save",
    Screen => "Screen",
    Screenshot => "Screenshot",
    SearchComponentsAndLicences => "Search components and licences",
    Seen => "Seen",
    SelectAMachineFirst => "Select a machine first.",
    SetTheAddressInNetwork => "Set the address in Network",
    Settings => "Settings",
    ShareAFolder => "Share a folder…",
    SharedFolders => "Shared folders",
    ShowConsole => "Show console",
    ShowDetails => "Show details",
    ShowLogs => "Show logs",
    ShowMachine => "Show machine",
    ShowOrHideTheEmulated => "Show or hide the emulated CPU load",
    ShowOrHideTheLibrary => "Show or hide the library",
    ShowScreen => "Show screen",
    ShowingTheConsole => "Showing the console",
    ShowingTheScreen => "Showing the screen",
    SourceAFileOrAn => "Source: a file or an HTTPS address",
    Start => "Start",
    StartAgain => "Start again",
    StartOver => "Start over",
    StartWithStandIns => "Start with stand-ins…",
    CopyTheDisks => "Copy the disks…",
    CopyTheDisksAndMove => "Copy the disks and move…",
    Started => "Started",
    StartingUpTheSystem => "Starting up the system…",
    StartupFirmware => "Startup & firmware",
    StartupMessagesOn => "Startup messages on",
    StopSharing => "Stop sharing",
    Storage => "Storage",
    Thanks => "Thanks",
    TheConsoleUsesThisLine => "The console uses this line. On a machine with graphics, the PROM may print on the screen instead.",
    TheMachinePausedBecauseTheresNo => "The machine paused because there's no space left to write to its disk.",
    TheMachineStopped => "The machine stopped.",
    ThisComputer => "This computer",
    ThisMachineHasNoCdDrive => "This machine has no CD drive.",
    ThisMachineHasNoScreen => "This machine has no screen.",
    ThisMachineIsRunningHardware => "This machine is running. Hardware settings are locked until it is powered off.",
    TwoTimes => "2×",
    TypeIt => "Type it",
    TypeLabel => "Type",
    Unmute => "Unmute",
    Upgrade => "Upgrade",
    UseDiscsIAlreadyHave => "Use discs I already have",
    UseTheStandardCables => "Use the standard cables",
    UseThisAddressInstead => "Use this address instead",
    Versions => "Versions",
    WatchFor => "Watch for",
    WhereShouldTheDiscsComeFrom => "Where should the discs come from?",
    WhereShouldTheDiskLive => "Where should the disk live?",
}

// Keys on the on-screen keyboard and the console's key row: the cap, and the name a screen reader says.
key_names! {
    KeyName,
    Esc => ("Esc", "Escape"),
    Tab => ("Tab", "Tab"),
    Enter => ("Enter", "Enter"),
    Control => ("Ctrl", "Control"),
    Alt => ("Alt", "Alt"),
    Shift => ("Shift", "Shift"),
    Home => ("Home", "Home"),
    End => ("End", "End"),
    PageUp => ("PgUp", "Page up"),
    PageDown => ("PgDn", "Page down"),
    Insert => ("Ins", "Insert"),
    Delete => ("Del", "Delete"),
    ArrowLeft => ("←", "Left arrow"),
    ArrowUp => ("↑", "Up arrow"),
    ArrowDown => ("↓", "Down arrow"),
    ArrowRight => ("→", "Right arrow"),
    CtrlC => ("Ctrl-C", "Ctrl-C"),
    MoreKeys => ("Fn", "More keys"),
}

// What the Android app says when something went wrong or cannot be done, including what the core reports itself.
ui_strings! {
    AndroidError,
    AnImportIsAlreadyInProgress => "An import is already in progress.",
    AudioFocusWasDenied => "Audio focus was denied.",
    AudioOutputControlFailed => "Audio output control failed.",
    ConsoleInputIsFullTryAgain => "Console input is full. Try again.",
    ConsoleInputStoppedSomeTextWas => "Console input stopped. Some text was not sent.",
    ChooseARawCdImage => "Choose a raw CD image.",
    CouldNotChangeTheCd => "Could not change the CD.",
    CouldNotCreateTheMachine => "Could not create the machine.",
    CouldNotFindTheCdDrive => "Could not find the CD drive.",
    CouldNotLoadCdSettings => "Could not load CD settings.",
    CouldNotLoadDiagnostics => "Could not load diagnostics.",
    CouldNotLoadMachineSettings => "Could not load machine settings.",
    CouldNotLoadNetworkSettings => "Could not load network settings.",
    CouldNotLoadTheMachineLibrary => "Could not load the machine library.",
    CouldNotOpenTheMachineScreen => "Could not open the machine screen.",
    CouldNotOpenTheMachineService => "Could not open the machine service.",
    CouldNotOpenTheSelectedFile => "Could not open the selected file.",
    CouldNotOpenTheSerialConsole => "Could not open the serial console.",
    CouldNotPrepareTheMachine => "Could not prepare the machine.",
    CouldNotPrepareTheMediaImport => "Could not prepare the media import.",
    CouldNotReadTheSelectedFile => "Could not read the selected file.",
    CouldNotReadTheSelectedFolder => "Could not read the selected folder.",
    CouldNotSaveMachineSettings => "Could not save machine settings.",
    CouldNotSaveNetworkSettings => "Could not save network settings.",
    CouldNotSaveTheScreenshot => "Could not save the screenshot.",
    CouldNotSendInputToTheMachine => "Could not send input to the machine.",
    CouldNotTransferTheMachine => "Could not transfer the machine.",
    CouldNotUseThatFolderName => "Could not use that folder name.",
    CouldNotWriteToTheSelectedDestination => "Could not write to the selected destination.",
    FinishOrDiscardTheCopiedFile => "Finish or discard the copied file before opening another.",
    FinishTheCurrentTransferFirst => "Finish the current transfer first.",
    NeedsMoreMemoryThanThisDeviceHas => "Needs more memory than this device has",
    NoSupportedMachinesAreAvailable => "No supported machines are available.",
    NotEnoughFreeSpace => "Not enough free space.",
    OpenOneFileAtATime => "Open one file at a time.",
    OrigamiCouldntCheckTheMemoryAvailable => "Origami couldn't check the memory available on this device. Try again.",
    OrigamiDoesntHavePermissionToRead => "Origami doesn't have permission to read this file. Open it again from Files.",
    OutboundNetworkingIsUnavailableForThisMachine => "Outbound networking is unavailable for this machine.",
    PowerOffTheMachineToChange => "Power off the machine to change its CD.",
    TextIsTooLongSendSmallerParts => "Text is too long. Send smaller parts.",
    TheCdIsAlreadyAttached => "The CD is already attached.",
    TheCopiedFileIsNoLonger => "The copied file is no longer available. Open it again.",
    TheExportStoppedButTheIncomplete => "The export stopped, but the incomplete folder could not be removed.",
    TheFileEndedEarly => "The file ended early.",
    TheFileIsLongerThanReported => "The file is longer than reported.",
    TheHardwareDisplayIsUnavailable => "The hardware display is unavailable.",
    TheMachinesSettingsChangedWhileOrigami => "The machine's settings changed while Origami was preparing to start it. Try Start again.",
    TheScreenshotWasSavedButNo => "The screenshot was saved, but no app could open it.",
    TheSelectedArchiveIsInvalid => "The selected archive is invalid.",
    TheSelectedFileIsTooLarge => "The selected file is too large.",
    TheTemporaryTransferFilesCouldNot => "The temporary transfer files could not be removed.",
    ThisMachineIsntSupportedOnAndroid => "This machine isn't supported on Android.",
    ThisPictureSizeIsNotSupported => "This picture size is not supported on this device. Try Fit.",
    WaitForTheCurrentCdChange => "Wait for the current CD change to finish.",
}

// The Android library screen.
ui_strings! {
    LibraryLabel,
    ChooseANetworkMode => "Choose a network mode.",
    Export => "Export…",
    ImportAMachine => "Import a machine…",
    LoadingMachines => "Loading machines…",
    LoadingNetworkSettings => "Loading network settings…",
    MachineDetails => "Machine details",
    MoreOptions => "More options",
    NotFound => "Not found",
    RunningMachines => "Running machines",
    Show => "Show",
}

// The Android guest and console screens.
ui_strings! {
    GuestLabel,
    ConnectingToTheScreen => "Connecting to the screen…",
    DecreaseTextSize => "Decrease text size",
    DirectTouch => "Direct touch",
    ExitFullScreen => "Exit full screen",
    HideKeyboard => "Hide keyboard",
    IncreaseTextSize => "Increase text size",
    Left => "Left",
    LeftMouseButton => "Left mouse button",
    Middle => "Middle",
    MiddleMouseButton => "Middle mouse button",
    MoveSelectionEnd => "Move selection end",
    MoveSelectionStart => "Move selection start",
    ResizeConsolePanel => "Resize console panel",
    Retry => "Retry",
    Right => "Right",
    RightMouseButton => "Right mouse button",
    ScreenReady => "Screen ready",
    ShowKeyboard => "Show keyboard",
    TextToType => "Text to type",
    Trackpad => "Trackpad",
    TypeText => "Type text",
}

// The Android settings and preferences screens.
ui_strings! {
    SettingsLabel,
    Allow => "Allow",
    Default => "Default",
    DetachDrive => "Detach drive?",
    ExtraKeysWithAHardwareKeyboard => "Extra keys with a hardware keyboard",
    FreeOnThisDevice => "Free on this device",
    InTheBackground => "In the background",
    LocalNetworkAccessIsOffIrix => "Local network access is off. IRIX can reach the internet but not other devices on your network.",
    ManageStorage => "Manage storage",
    NoDrivesAttached => "No drives attached",
    NoGraphicsConfigured => "No graphics configured",
    Notifications => "Notifications",
    OpenOrigamiInFilesToAdd => "Open Origami in Files to add or copy files into shared folders. Shared folders can't be renamed or deleted in Files.",
    Touch => "Touch",
    TurnOn => "Turn on",
    UseCpuCopiesForNewSessions => "Use CPU copies for new sessions.",
    UsedByDownloads => "Used by downloads",
    UsedByMachines => "Used by machines",
}

// Importing, exporting and attaching media on Android.
ui_strings! {
    TransferLabel,
    AddingDisk => "Adding disk",
    Cancelling => "Cancelling…",
    Cd => "CD",
    ChangeDisk => "Change disk…",
    ChangeRom => "Change ROM…",
    CheckingDownloadedDisks => "Checking downloaded disks",
    ChooseAnOrigamiMachineFolderDisk => "Choose an Origami machine folder, disk image, CD image or firmware file.",
    ChooseDisk => "Choose disk…",
    ChooseRom => "Choose ROM…",
    CopyingTheDisks => "Copying the disks",
    CreatingMachine => "Creating machine",
    DiskSelected => "Disk selected",
    ExportingMachine => "Exporting machine",
    FileCopied => "File copied",
    Finishing => "Finishing",
    Firmware => "Firmware",
    ImportingCd => "Importing CD",
    ImportingMachine => "Importing machine",
    InsertAsCd => "Insert as CD",
    RepairingDisk => "Repairing disk",
    RepairingFirmware => "Repairing firmware",
    RomSelected => "ROM selected",
    SelectedFile => "Selected file",
    TheOriginalFilesStayUnchanged => "The original files stay unchanged.",
}

// The Android device diagnostics rows.
ui_strings! {
    DiagnosticsLabel,
    AndroidApi => "Android API",
    AndroidBuild => "Android build",
    AppVersion => "App version",
    CpuCopiedPixelBytes => "CPU-copied pixel bytes",
    CpuPixelsCopied => "CPU pixels copied",
    Device => "Device",
    DeviceAbis => "Device ABIs",
    DisplayCounters => "Display counters",
    DisplayLines => "Display lines",
    DisplayPath => "Display path",
    Frames => "Frames",
    GpuImportRequested => "GPU import requested",
    GpuImportRequestedAndCpuPixelsCopied => "GPU import requested and CPU pixels copied",
    Guest => "Guest",
    GuestState => "Guest state",
    ImportedLines => "Imported lines",
    InstalledApkSha256 => "Installed APK SHA-256",
    KernelArchitecture => "Kernel architecture",
    PageSize => "Page size",
    ProcessBitness => "Process bitness",
    Unavailable => "Unavailable",
}

// Android dialogs, notices and notifications.
ui_strings! {
    AlertText,
    AndroidShowsANotificationWhileA => "Android shows a notification while a machine runs. It's how you can pause or power off a machine from anywhere.",
    DiscardThisMachine => "Discard this machine?",
    DownloadRequiredFilesOverMobileData => "Download required files over mobile data?",
    IrixCanUseTheInternetWithout => "IRIX can use the internet without this. Allow it to reach file servers and other computers on your Wi-Fi.",
    IrixKeepsTheEmulatedProcessorsBusy => "IRIX keeps the emulated processors busy even when it looks idle. Your device may get warm and its battery will drain faster while a machine runs.",
    LetMachinesReachYourLocalNetwork => "Let machines reach your local network?",
    MachinesUseALotOfPower => "Machines use a lot of power",
    ManageSharedFoldersInOrigami => "Manage shared folders in Origami.",
    NotNow => "Not now",
    NotificationsAreOffForOrigami => "Notifications are off for Origami.",
    PowerOffThisMachine => "Power off this machine?",
    SavedToPicturesOrigami => "Saved to Pictures/Origami",
    ShowRunningMachinesInNotifications => "Show running machines in notifications?",
    ShowsEachMachineWhileItRuns => "Shows each machine while it runs.",
    StorageAlmostFull => "Storage almost full",
    TurnThePhoneSidewaysForA => "Turn the phone sideways for a bigger picture.",
}

/// Words that carry one fact from the caller. Each is a function so a caller
/// cannot misspell a placeholder or leave one unfilled.
pub fn android_closed_origami(name: &str) -> String {
    format!("Android closed Origami while {name} was running. Changes not yet saved to its disk may be lost.")
}

pub fn battery_low(name: &str) -> String {
    format!("Battery low. {name} is still running.")
}

pub fn close_other_apps(name: &str) -> String {
    format!("Close other apps or give {name} less memory.")
}

pub fn device_is_hot(name: &str) -> String {
    format!("The device is hot, so {name} is running slower.")
}

pub fn exported(name: &str) -> String {
    format!("Exported {name}")
}

/// `free` is the amount, such as `120 MB`.
pub fn free_left(free: &str) -> String {
    format!("{free} left. Machines may fail to save their disks.")
}

/// `key` is the key's spoken name.
pub fn key_locked(key: &str) -> String {
    format!("{key}, locked")
}

pub fn key_on(key: &str) -> String {
    format!("{key}, on")
}

pub fn machine_ready(name: &str) -> String {
    format!("{name} is ready. Choose what to do next.")
}

pub fn machines_running(count: u32) -> String {
    format!("{count} machines running")
}

pub fn not_enough_memory(name: &str) -> String {
    format!("This device doesn't have enough free memory for {name}. Power off another machine or choose less memory in Settings.")
}

pub fn paused_to_cool(name: &str) -> String {
    format!("Paused {name} to let the device cool down.")
}

pub fn screen_name(name: &str) -> String {
    format!("{name} screen")
}

/// `status` is the reason the screen gave, already worded.
pub fn screen_stopped(status: &str) -> String {
    format!("The screen stopped. {status}")
}

pub fn screenshot_file_name(name: &str, date: &str, time: &str) -> String {
    format!("{name} {date} at {time}.png")
}

pub fn stopped_by_android(name: &str) -> String {
    format!("{name} was stopped by Android")
}

/// A memory size, such as `512 MiB`.
pub fn mib(size: u32) -> String {
    format!("{size} MiB")
}

/// A model with its default memory, as the New Machine picker lists it.
pub fn model_with_memory(label: &str, size: u32) -> String {
    format!("{label}, {}", mib(size))
}

/// A port forward in one line, such as `TCP 8080 → 80`.
pub fn port_forward_summary(protocol: &str, host_port: u16, guest_port: u16) -> String {
    format!("{} {host_port} → {guest_port}", protocol.to_uppercase())
}

/// A title that heads a row of values.
pub fn title_with_colon(title: &str) -> String {
    format!("{title}:")
}

/// A title and what it says, read together.
pub fn title_and_value(title: &str, value: &str) -> String {
    format!("{title}: {value}")
}

/// The cap of function key `number` (1 to 12).
pub fn function_key(number: u8) -> String {
    format!("F{number}")
}

/// What the Machine ID field says under it; `next` is the next free ID.
pub fn machine_id_caption(next: u32) -> String {
    format!("Sets the machine's serial number, host ID and Ethernet address. {next} is the next free ID.")
}

/// The pointer hint over the picture while the mouse is captured.
pub fn capture_hint(platform: super::Platform) -> String {
    let keys = if platform == super::Platform::Macos {
        "⌃⌥"
    } else {
        "Ctrl+Alt"
    };
    format!("Mouse captured. Press {keys} to release.")
}

/// The line shown while a machine powers off; `force` is a force quit.
pub fn power_off_progress(name: &str, force: bool) -> String {
    if force {
        format!("Force quitting {name}…")
    } else {
        format!("Powering off {name}…")
    }
}

/// The About version line, such as `Version 0.6.2`, from a bare version or a
/// tag (`v0.6.2`).
pub fn version_line(version: &str) -> String {
    format!("Version {}", version.trim().trim_start_matches('v'))
}

/// Every variant of every enum above with its text, a key by its cap.
pub fn every_text() -> Vec<(String, &'static str)> {
    fn texts<T: Copy + std::fmt::Debug>(
        all: &'static [T],
        text: fn(T) -> &'static str,
    ) -> Vec<(String, &'static str)> {
        all.iter().map(|v| (format!("{v:?}"), text(*v))).collect()
    }
    [
        texts(UiString::ALL, UiString::text),
        texts(KeyName::ALL, KeyName::cap),
        texts(AndroidError::ALL, AndroidError::text),
        texts(LibraryLabel::ALL, LibraryLabel::text),
        texts(GuestLabel::ALL, GuestLabel::text),
        texts(SettingsLabel::ALL, SettingsLabel::text),
        texts(TransferLabel::ALL, TransferLabel::text),
        texts(DiagnosticsLabel::ALL, DiagnosticsLabel::text),
        texts(AlertText::ALL, AlertText::text),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_line_is_the_same_for_a_tag_and_a_number() {
        assert_eq!(version_line("0.6.2"), "Version 0.6.2");
        assert_eq!(version_line("v0.6.2"), "Version 0.6.2");
    }

    #[test]
    fn the_hints_name_the_platforms_release_keys() {
        use super::super::Platform;
        assert_eq!(
            capture_hint(Platform::Macos),
            "Mouse captured. Press ⌃⌥ to release."
        );
        assert_eq!(
            capture_hint(Platform::Linux),
            "Mouse captured. Press Ctrl+Alt to release."
        );
        assert_eq!(power_off_progress("Fuel", false), "Powering off Fuel…");
        assert_eq!(power_off_progress("Fuel", true), "Force quitting Fuel…");
    }

    #[test]
    fn the_machine_id_caption_names_the_next_free_id() {
        assert!(machine_id_caption(7).ends_with("7 is the next free ID."));
    }

    /// The words a person reads: case, a closing ellipsis or full stop do not make a new word.
    fn reading(text: &str) -> String {
        text.trim_end_matches(['…', '.']).to_lowercase()
    }

    /// A button that opens a dialog keeps its ellipsis; the dialog's title does not.
    const BUTTON_AND_TITLE: [(&str, &str); 1] = [("AddAPackage2", "AddAPackage")];

    #[test]
    fn no_two_variants_say_the_same_thing() {
        let mut seen: std::collections::BTreeMap<String, String> = Default::default();
        let mut same = Vec::new();
        for (variant, text) in every_text() {
            if let Some(other) = seen.insert(reading(text), variant.clone()) {
                let role_pair = BUTTON_AND_TITLE
                    .iter()
                    .any(|(a, b)| [&other[..], &variant[..]].iter().all(|v| v == a || v == b));
                if !role_pair {
                    same.push(format!("{other} and {variant}: {text:?}"));
                }
            }
        }
        assert!(same.is_empty(), "say the same thing:\n{}", same.join("\n"));
    }

    // The desktop apps' name for the button, kept so their code does not change.
    const DESKTOP_ORDINAL_NAMES: [&str; 1] = ["AddAPackage2"];

    #[test]
    fn variant_names_say_what_they_are_for_not_how_many_there_are() {
        for (variant, _) in every_text() {
            if DESKTOP_ORDINAL_NAMES.contains(&variant.as_str()) {
                continue;
            }
            let digits = variant
                .chars()
                .rev()
                .take_while(char::is_ascii_digit)
                .count();
            assert!(digits != 1, "{variant} is named by an ordinal");
        }
    }

    #[test]
    fn no_text_carries_a_placeholder_or_a_dot_separator() {
        for (variant, text) in every_text() {
            assert!(!text.contains('·'), "{variant} uses a separator dot");
            assert!(
                !text.contains(['{', '}']),
                "{variant} has a placeholder: write a helper function instead"
            );
        }
    }

    #[test]
    fn the_helpers_fill_what_they_are_given_and_leave_no_placeholder() {
        let said = [
            android_closed_origami("Fuel"),
            battery_low("Fuel"),
            close_other_apps("Fuel"),
            device_is_hot("Fuel"),
            exported("Fuel"),
            free_left("120 MB"),
            key_locked("Control"),
            key_on("Control"),
            machine_ready("Fuel"),
            machines_running(3),
            not_enough_memory("Fuel"),
            paused_to_cool("Fuel"),
            screen_name("Fuel"),
            screen_stopped("It ended."),
            screenshot_file_name("Fuel", "2026-12-10", "09.15"),
            stopped_by_android("Fuel"),
        ];
        for text in &said {
            assert!(!text.contains(['{', '}']), "{text}");
        }
        assert_eq!(exported("Fuel"), "Exported Fuel");
        assert_eq!(machines_running(3), "3 machines running");
        assert_eq!(
            screenshot_file_name("Fuel", "2026-12-10", "09.15"),
            "Fuel 2026-12-10 at 09.15.png"
        );
        assert_eq!(mib(512), "512 MiB");
        assert_eq!(
            model_with_memory("Fuel, 1 CPU", 512),
            "Fuel, 1 CPU, 512 MiB"
        );
        assert_eq!(port_forward_summary("tcp", 8080, 80), "TCP 8080 → 80");
        assert_eq!(title_with_colon("CPU"), "CPU:");
        assert_eq!(title_and_value("CPU", "10%"), "CPU: 10%");
        assert_eq!(function_key(5), "F5");
    }

    #[test]
    fn a_key_has_a_cap_and_a_spoken_name() {
        assert_eq!(KeyName::Esc.cap(), "Esc");
        assert_eq!(KeyName::Esc.spoken(), "Escape");
        assert_eq!(KeyName::PageUp.cap(), "PgUp");
        assert_eq!(KeyName::PageUp.spoken(), "Page up");
    }

    #[test]
    fn the_machine_commands_use_the_shared_words() {
        let commands = super::super::commands_for(super::super::Platform::Linux);
        let title = |id: &str| commands.iter().find(|c| c.id == id).unwrap().title.clone();
        assert_eq!(title("machine.reset"), UiString::Reset.text());
        assert_eq!(title("machine.resume"), UiString::Resume.text());
        assert_eq!(title("machine.stop"), UiString::PowerOff.text());
    }
}
