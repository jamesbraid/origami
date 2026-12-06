//! Words the three apps show in the same places: dialog titles, buttons,
//! labels and tooltips. An app asks for one by variant, so they cannot drift.

/// Defines [`UiString`] from one list of variants and their text.
macro_rules! ui_strings {
    ($($variant:ident => $text:expr,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum UiString {
            $($variant),*
        }

        impl UiString {
            pub const ALL: &'static [UiString] = &[$(UiString::$variant),*];

            pub fn text(self) -> &'static str {
                match self {
                    $(UiString::$variant => $text),*
                }
            }
        }
    };
}

ui_strings! {
    Origami => "Origami",
    AboutOrigami => "About Origami",
    Acknowledgements => "Acknowledgements",
    Add => "Add",
    AddADiskImage => "Add a disk image…",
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
    Cancel => "Cancel",
    CancelInstall => "Cancel install",
    CancelQuit => "Cancel quit",
    CancelStart => "Cancel start",
    CaptureMouse => "Capture mouse",
    CaptureOnClick => "Capture on click",
    ChangeCd => "Change CD",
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
    Detach => "Detach",
    Diagnostics => "Diagnostics",
    Disk => "Disk",
    DiskSize => "Disk size",
    DiskSizeGb => "Disk size (GB)",
    Done => "Done",
    DownloadThem => "Download them",
    DownloadedDisks => "Downloaded disks",
    DrawOnTheHostGpu => "Draw on the host GPU",
    Drives => "Drives",
    Eject => "Eject",
    EmulatedCpusOnly => "emulated CPUs only",
    EraseThisDiskAndInstall => "Erase this disk and install onto it",
    EthernetAddress => "Ethernet address",
    Folder => "Folder",
    FollowMyMouse => "Follow my mouse",
    ForceQuitInstead => "Force quit instead",
    FromTheMachineId => "From the machine ID",
    Gb => "GB",
    General => "General",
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
    KeepRunning => "Keep running",
    KeyboardShortcuts => "Keyboard shortcuts",
    LessThanATenthOfACore => "less than 0.1 cores",
    Licences => "Licences",
    Logs => "Logs",
    Machine => "Machine",
    MachineFolder => "Machine folder",
    MachineId => "Machine ID",
    MachineIdRange => "Machine ID (1 to 2999)",
    MemoryPerNode => "Memory per node",
    Mode => "Mode",
    Model => "Model",
    More => "More",
    Name => "Name",
    NameInIrix => "Name in IRIX",
    NeedsAnInternetConnection => "Needs an internet connection until the install ends.",
    NeedsUpgrade => "Needs upgrade",
    NewMachine => "New machine",
    NewMachineFromThisDisk => "New machine from this disk",
    NoDownloadedDisks => "No downloaded disks",
    Nodes => "Nodes",
    OpenInNewWindow => "Open in new window",
    OpenTheMainMenu => "Open the main menu",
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
    ProcessorsPerNode => "Processors per node",
    QuitAndLeaveRunning => "Quit and leave running",
    Reading => "Reading…",
    Recommended => "Recommended",
    Remove => "Remove",
    Resets => "Resets",
    Restart => "Restart",
    RunTheseAsRootIn => "Run these as root in IRIX once it is up with nfs.sw.nfs installed. Files you write land on this computer as you.",
    Screen => "Screen",
    SearchComponentsAndLicences => "Search components and licences",
    Seen => "Seen",
    SelectAMachineFirst => "Select a machine first.",
    SetTheAddressInNetwork => "Set the address in Network",
    Settings => "Settings",
    ShareAFolder => "Share a folder…",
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
    Started => "Started",
    StartingUpTheSystem => "Starting up the system…",
    StartupFirmware => "Startup & firmware",
    StartupMessagesOn => "Startup messages on",
    StopSharing => "Stop sharing",
    Storage => "Storage",
    Thanks => "Thanks",
    TheConsoleUsesThisLine => "The console uses this line. On a machine with graphics, the PROM may print on the screen instead.",
    TheMachineStopped => "The machine stopped.",
    ThisComputer => "This computer",
    ThisMachineHasNoScreen => "This machine has no screen.",
    ThisMachineIsRunningHardware => "This machine is running. Hardware settings are locked until it is powered off.",
    TypeIt => "Type it",
    TypeLabel => "Type",
    Upgrade => "Upgrade",
    UseDiscsIAlreadyHave => "Use discs I already have",
    UseThisAddressInstead => "Use this address instead",
    Versions => "Versions",
    WatchFor => "Watch for",
    WhereShouldTheDiscsComeFrom => "Where should the discs come from?",
    WhereShouldTheDiskLive => "Where should the disk live?",
}

pub(super) const RESET_TITLE: &str = "Reset";
pub(super) const RESUME_TITLE: &str = "Resume";

pub(super) fn storage_disk_write_failed() -> &'static str {
    "The machine paused because there's no space left to write to its disk."
}

/// Android copy. Named placeholders are substituted by the caller.
pub fn android_text(key: &str) -> Option<&'static str> {
    use super::{empty_state, state_label, EmptyKind, ShownState};

    Some(match key {
        "console.panel.resize" => "Resize console panel",
        "console.selection.start" => "Move selection start",
        "console.selection.end" => "Move selection end",
        "library.title" => "Machines",
        "library.import" => "Import a machine…",
        "library.export" => "Export…",
        "library.exported" => "Exported {name}",
        "transfer.importing" => "Importing machine",
        "transfer.importing_cd" => "Importing CD",
        "transfer.exporting" => "Exporting machine",
        "transfer.cleanup_error" => "The temporary transfer files could not be removed.",
        "transfer.cleanup_created" => "The machine was created, but the temporary transfer files could not be removed.",
        "transfer.cleanup_exported" => "The machine was exported, but the temporary transfer files could not be removed.",
        "transfer.cleanup_cd" => "The CD was imported, but the temporary transfer files could not be removed.",
        "transfer.checking_disks" => "Checking downloaded disks",
        "transfer.repairing_disk" => "Repairing disk",
        "transfer.repairing_firmware" => "Repairing firmware",
        "transfer.finishing" => "Finishing",
        "transfer.adding_disk" => "Adding disk",
        "transfer.failed" => "Could not transfer the machine.",
        "transfer.invalid_archive" => "The selected archive is invalid.",
        "media.external.too_many" => "Open one file at a time.",
        "media.external.permission" => "Origami doesn't have permission to read this file. Open it again from Files.",
        "media.external.unsupported" => "Choose an Origami machine folder, disk image, CD image or firmware file.",
        "transfer.external_open_again" => "The copied file is no longer available. Open it again.",
        "transfer.external_too_large" => "The selected file is too large.",
        "transfer.external_ready" => "File copied. Choose what to do next.",
        "transfer.external_unnamed" => "Selected file",
        "transfer.external.title" => "File copied",
        "transfer.external.body" => "{name} is ready. Choose what to do next.",
        "transfer.external.new_machine" => "New machine from this disk",
        "transfer.external.insert_cd" => "Insert as CD",
        "storage.disk_write_failed" => storage_disk_write_failed(),
        "transfer.busy" => "Finish the current transfer first.",
        "transfer.external_pending" => "Finish or discard the copied file before opening another.",
        "transfer.folder_error" => "Could not read the selected folder.",
        "transfer.destination_error" => "Could not write to the selected destination.",
        "transfer.partial_error" => "The export stopped, but the incomplete folder could not be removed.",
        "screen.picture_unsupported" => "This picture size is not supported on this device. Try Fit.",
        "screen.screenshot_open_error" => "The screenshot was saved, but no app could open it.",
        "library.delete" => "Delete…",
        "library.delete.title" => "Delete {name}?",
        "library.delete.body" => "Its disks, firmware settings and everything in its folder are deleted. This can't be undone.",
        "library.delete.confirm" | "key.delete" => "Delete",
        "library.deleted" => "{name} deleted",
        "library.show" => "Show",
        "library.choose" => empty_state(EmptyKind::NoneSelected).title,
        "library.loading" => "Loading machines…",
        "library.empty.title" => empty_state(EmptyKind::NoMachines).title,
        "library.empty.body" => empty_state(EmptyKind::NoMachines).sentence,
        "library.new" | "setup.title" => UiString::NewMachine.text(),
        "library.details" => "Machine details",
        "library.cancel" | "navigation.cancel" | "setup.cancel" | "mobile_data.cancel" => UiString::Cancel.text(),
        "machine.android.unsupported" => "This machine isn't supported on Android.",
        "machine.memory.check_unavailable" => "Origami couldn't check the memory available on this device. Try again.",
        "machine.memory.unavailable" => "Needs more memory than this device has",
        "machine.memory.start_refused" => "This device doesn't have enough free memory for {name}. Power off another machine or choose less memory in Settings.",
        "machine.stopped.title" => "{name} was stopped by Android",
        "machine.stopped.body" => "Android closed Origami while {name} was running. Changes not yet saved to its disk may be lost.",
        "machine.stopped.low_memory" => "Close other apps or give {name} less memory.",
        "machine.diagnostics" | "diagnostics.title" => UiString::Diagnostics.text(),
        "diagnostics.device" => "Device",
        "diagnostics.android_api" => "Android API",
        "diagnostics.android_build" => "Android build",
        "diagnostics.kernel_architecture" => "Kernel architecture",
        "diagnostics.device_abis" => "Device ABIs",
        "diagnostics.process_bitness" => "Process bitness",
        "diagnostics.page_size" => "Page size",
        "diagnostics.app_version" => "App version",
        "diagnostics.apk_sha256" => "Installed APK SHA-256",
        "diagnostics.guest" => "Guest",
        "diagnostics.guest_state" => "Guest state",
        "diagnostics.display_path" => "Display path",
        "diagnostics.display_counters" => "Display counters",
        "diagnostics.frames" => "Frames",
        "diagnostics.display_lines" => "Display lines",
        "diagnostics.imported_lines" => "Imported lines",
        "diagnostics.copied_bytes" => "CPU-copied pixel bytes",
        "diagnostics.unavailable" => "Unavailable",
        "diagnostics.import_and_copy" => "GPU import requested and CPU pixels copied",
        "diagnostics.import" => "GPU import requested",
        "diagnostics.copy_pixels" => "CPU pixels copied",
        "setup.name" => UiString::Name.text(),
        "setup.machine" => UiString::Machine.text(),
        "setup.engine" => "Engine",
        "setup.model" => UiString::Model.text(),
        "setup.disk" => UiString::Disk.text(),
        "setup.firmware" => "Firmware",
        "setup.rom.choose" => "Choose ROM…",
        "setup.rom.change" => "Change ROM…",
        "setup.disk.choose" => "Choose disk…",
        "setup.disk.change" => "Change disk…",
        "setup.create" => UiString::Create.text(),
        "setup.back" | "navigation.back" | "settings.back" | "screen_back" => UiString::Back.text(),
        "setup.creating" => "Creating machine",
        "setup.rom.selected" => "ROM selected",
        "setup.disk.selected" => "Disk selected",
        "setup.required" => "Choose a machine, name, ROM and disk.",
        "setup.source_copy" => "The original files stay unchanged.",
        "setup.progress" => "Preparing files",
        "setup.model.empty" => "No supported machines are available.",
        "setup.use_image" => "Use a disk image I already have",
        "setup.discard.title" => "Discard this machine?",
        "setup.discard.confirm" => "Discard",
        "cd.title" => "CD",
        "cd.choose" => UiString::InsertACdImage.text(),
        "cd.change" => "Change CD",
        "cd.remove" => UiString::Eject.text(),
        "cd.recover" => "Clear interrupted CD import",
        "cd.stop_required" => "Power off the machine to change its CD.",
        "cd.busy" => "Wait for the current CD change to finish.",
        "cd.unavailable" => "This machine has no CD drive.",
        "screen_keyboard" => "Show keyboard",
        "screen_hide_keyboard" => "Hide keyboard",
        "screen_trackpad" | "preferences.trackpad" => "Trackpad",
        "screen_direct_touch" | "preferences.direct_touch" => "Direct touch",
        "screen_console" => UiString::ShowConsole.text(),
        "screen_power" | "machine.stop" => UiString::PowerOff.text(),
        "screen_capture_mouse" => UiString::CaptureMouse.text(),
        "screen_fullscreen" => "Full screen",
        "screen_exit_fullscreen" => "Exit full screen",
        "screen_fit" => "Fit",
        "screen_actual_size" => "Actual size",
        "screen_double" => "2×",
        "screen_mute" => "Mute",
        "screen_unmute" => "Unmute",
        "audio.focus_denied" => "Audio focus was denied.",
        "audio.output_failed" => "Audio output control failed.",
        "screen_trackpad_caption" => "Drag anywhere to move the pointer. Tap to click.",
        "screen_direct_touch_caption" => "The pointer goes where you touch.",
        "screen_left" => "Left",
        "screen_middle" => "Middle",
        "screen_right" => "Right",
        "screen_left_accessible" => "Left mouse button",
        "screen_middle_accessible" => "Middle mouse button",
        "screen_right_accessible" => "Right mouse button",
        "screen_type_text" => "Type text…",
        "screen_type_text_title" => "Type text",
        "screen_type_text_field" => "Text to type",
        "screen_type_it" => UiString::TypeIt.text(),
        "screen_label" => "{name} screen",
        "screen_portrait_hint" => "Turn the phone sideways for a bigger picture.",
        "console.paste" => "Paste",
        "key.escape" => "Escape",
        "key.tab" => "Tab",
        "key.control" => "Control",
        "key.alt" => "Alt",
        "key.shift" => "Shift",
        "key.left" => "Left arrow",
        "key.up" => "Up arrow",
        "key.down" => "Down arrow",
        "key.right" => "Right arrow",
        "key.more" => "More keys",
        "key.page_up" => "Page up",
        "key.page_down" => "Page down",
        "key.insert" => "Insert",
        "key.home" => "Home",
        "key.end" => "End",
        "key.f1" => "F1",
        "key.f2" => "F2",
        "key.f3" => "F3",
        "key.f4" => "F4",
        "key.f5" => "F5",
        "key.f6" => "F6",
        "key.f7" => "F7",
        "key.f8" => "F8",
        "key.f9" => "F9",
        "key.f10" => "F10",
        "key.f11" => "F11",
        "key.f12" => "F12",
        "key.on" => "{key}, on",
        "key.locked" => "{key}, locked",
        "install.step_counter" => "Step {n} of {total}",
        "notification.channel" => "Running machines",
        "notification.channel_description" => "Shows each machine while it runs.",
        "notification.pause" => UiString::Pause.text(),
        "notification.resume" | "machine.resume" => RESUME_TITLE,
        "machine.reset" => RESET_TITLE,
        "notification.power" => "Power off…",
        "notification.summary" => "{n} machines running",
        "notification.permission.title" => "Show running machines in notifications?",
        "notification.permission.body" => "Android shows a notification while a machine runs. It's how you can pause or power off a machine from anywhere.",
        "notification.not_now" => "Not now",
        "notification.continue" => "Continue",
        "notification.off" | "notification.banner" => "Notifications are off for Origami.",
        "notification.turn_on" | "preferences.turn_on" => "Turn on",
        "power.title" => "Machines use a lot of power",
        "power.body" => "IRIX keeps the emulated processors busy even when it looks idle. Your device may get warm and its battery will drain faster while a machine runs.",
        "power.ok" | "navigation.ok" => "OK",
        "thermal.running" => "The device is hot, so {name} is running slower.",
        "thermal.paused" => "Paused {name} to let the device cool down.",
        "battery.low" => "Battery low. {name} is still running.",
        "preferences.title" => UiString::Preferences.text(),
        "preferences.background" => "In the background",
        "preferences.keep_running" => "Keep machines running",
        "preferences.pause_machines" => "Pause machines",
        "preferences.touch" => "Touch",
        "preferences.mouse" => "Mouse",
        "preferences.default" => "Default",
        "preferences.hardware_keys" => "Extra keys with a hardware keyboard",
        "network.title" => "Network",
        "network.offline" => "Offline",
        "network.nat" => "Outbound NAT",
        "network.nat.caption" => "Internet through this device.",
        "network.loading" => "Loading network settings…",
        "network.retry" => "Retry",
        "network.shared_folders" => "Shared folders",
        "share.files_help" => "Open Origami in Files to add or copy files into shared folders. Shared folders can't be renamed or deleted in Files.",
        "share.name_error" => "Could not use that folder name.",
        "share.manage_in_origami" => "Manage shared folders in Origami.",
        "network.local.title" => "Let machines reach your local network?",
        "network.local.body" => "IRIX can use the internet without this. Allow it to reach file servers and other computers on your Wi-Fi.",
        "network.local.off" => "Local network access is off. IRIX can reach the internet but not other devices on your network.",
        "network.local.allow" => "Allow",
        "mobile_data.download" => "Download {size} over mobile data?",
        "mobile_data.download_unknown" => "Download required files over mobile data?",
        "mobile_data.confirm" => "Download",
        "storage.title" => "Storage almost full",
        "storage.remaining" => "{free} left. Machines may fail to save their disks.",
        "storage.manage" => "Manage storage",
        "storage.machines" | "preferences.machine_space" => "Used by machines",
        "storage.downloads" | "preferences.download_space" => "Used by downloads",
        "storage.free" | "preferences.free_space" => "Free on this device",
        "device.unsupported.title" => "This device can't run machines",
        "device.unsupported.body" => "Origami needs at least {n} GB of memory.",
        "notification.open" => "Open",
        "notification.title" => UiString::Origami.text(),
        "notification.content" => "Machine session",
        "notification.starting" => state_label(ShownState::Starting).word,
        "notification.running" => state_label(ShownState::Running).word,
        "notification.paused" => state_label(ShownState::Paused).word,
        "notification.saving" => state_label(ShownState::Saving).word,
        "notification.installing" => state_label(ShownState::Installing).word,
        "preferences.copy_mode" | "preferences.copy_display" | "screen.copy_mode" => "Copy display mode",
        "preferences.copy_mode_detail" => "Use CPU copies for new sessions.",
        "preferences.notifications" => "Notifications",
        "settings.add_disk" => UiString::AddADiskImage.text(),
        "settings.detach" => UiString::Detach.text(),
        "settings.detach_title" => "Detach drive?",
        "settings.eject" => UiString::Eject.text(),
        "settings.empty_drives" => "No drives attached",
        "settings.empty_graphics" => "No graphics configured",
        "settings.empty_shares" => empty_state(EmptyKind::NoSharedFolders).title,
        "settings.tcp" => "TCP",
        "settings.udp" => "UDP",
        "settings.host_port" => UiString::HostPort.text(),
        "settings.guest_port" => UiString::GuestPort.text(),
        "settings.add" => UiString::Add.text(),
        "about.title" => UiString::AboutOrigami.text(),
        "about.credits" => UiString::Acknowledgements.text(),
        "about.licenses" => UiString::Licences.text(),
        "about.copy_versions" => "Copy version information",
        "about.version_missing" => "Not found",
        "diagnostics.copy" => UiString::CopyReport.text(),
        "console.title" => UiString::Console.text(),
        "setup.importing" => "Importing machine…",
        "setup.cancelling" => "Cancelling…",
        "screen.ready" => "Screen ready",
        "machine.screen" => "Screen",
        "console.key.enter" => "Enter",
        "console.key.escape" => "Esc",
        "console.key.tab" => "Tab",
        "console.key.ctrl_c" => "Ctrl-C",
        "console.input.full" => "Console input is full. Try again.",
        "console.input.stopped" => "Console input stopped. Some text was not sent.",
        "console.input.too_long" => "Text is too long. Send smaller parts.",
        "console.zoom.in" => "Increase text size",
        "console.zoom.out" => "Decrease text size",
        "screen.connecting" => "Connecting to the screen…",
        "screen.error" => "The screen stopped. {status}",
        "screen.hardware_unavailable" => "The hardware display is unavailable.",
        "about.acknowledgements" => "Acknowledgements",
        "library.more" => "More options",
        "screen.screenshot" => "Screenshot",
        "screen.screenshot_saved" => "Saved to Pictures/Origami",
        "screen.screenshot_error" => "Could not save the screenshot.",
        "screen.screenshot_filename" => "{name} {date} at {time}.png",
        "network.outbound_unavailable" => "Outbound networking is unavailable for this machine.",
        "network.invalid_mode" => "Choose a network mode.",
        "power.confirm" => "Power off this machine?",
        "machine.running_elsewhere" => state_label(ShownState::LeftRunning).word,
        "error.service" => "Could not open the machine service.",
        "error.library" => "Could not load the machine library.",
        "error.screen" => "Could not open the machine screen.",
        "error.serial" => "Could not open the serial console.",
        "error.diagnostics" => "Could not load diagnostics.",
        "error.setup" => "Could not prepare the machine.",
        "error.create" => "Could not create the machine.",
        "error.network_load" => "Could not load network settings.",
        "error.network_save" => "Could not save network settings.",
        "error.cd_load" => "Could not load CD settings.",
        "error.cd_change" => "Could not change the CD.",
        "error.cd_attached" => "The CD is already attached.",
        "error.cd_target" => "Could not find the CD drive.",
        "error.cancelled" => "Cancelled",
        "error.settings_load" => "Could not load machine settings.",
        "error.settings_save" => "Could not save machine settings.",
        "error.input" => "Could not send input to the machine.",
        _ => return None,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_copy_reuses_shared_empty_states_controls_and_labels() {
        use super::super::{empty_state, state_label, EmptyKind, ShownState};

        assert_eq!(
            android_text("library.empty.title"),
            Some(empty_state(EmptyKind::NoMachines).title)
        );
        assert_eq!(
            android_text("library.empty.body"),
            Some(empty_state(EmptyKind::NoMachines).sentence)
        );
        assert_eq!(
            android_text("setup.title"),
            Some(UiString::NewMachine.text())
        );
        assert_eq!(
            android_text("console.input.full"),
            Some("Console input is full. Try again.")
        );
        assert_eq!(
            android_text("console.input.stopped"),
            Some("Console input stopped. Some text was not sent.")
        );
        assert_eq!(
            android_text("console.input.too_long"),
            Some("Text is too long. Send smaller parts.")
        );
        assert_eq!(
            android_text("transfer.repairing_firmware"),
            Some("Repairing firmware")
        );
        assert_eq!(android_text("transfer.finishing"), Some("Finishing"));
        assert_eq!(android_text("console.zoom.in"), Some("Increase text size"));
        assert_eq!(android_text("console.zoom.out"), Some("Decrease text size"));
        assert_eq!(android_text("cd.remove"), Some(UiString::Eject.text()));
        assert_eq!(
            android_text("screen_capture_mouse"),
            Some(UiString::CaptureMouse.text())
        );
        assert_eq!(
            android_text("notification.saving"),
            Some(state_label(ShownState::Saving).word)
        );
        assert_eq!(
            android_text("preferences.trackpad"),
            android_text("screen_trackpad")
        );
        let commands = super::super::commands_for(super::super::Platform::Linux);
        for key in ["machine.stop", "machine.resume", "machine.reset"] {
            let command = commands.iter().find(|command| command.id == key).unwrap();
            assert_eq!(android_text(key), Some(command.title.as_str()));
        }
    }

    #[test]
    fn android_copy_keeps_named_placeholders() {
        for (key, expected) in [
            ("library.delete.title", "Delete {name}?"),
            ("screen_label", "{name} screen"),
            ("screen.screenshot_filename", "{name} {date} at {time}.png"),
            (
                "network.outbound_unavailable",
                "Outbound networking is unavailable for this machine.",
            ),
            ("network.invalid_mode", "Choose a network mode."),
            ("key.locked", "{key}, locked"),
            ("install.step_counter", "Step {n} of {total}"),
            ("notification.summary", "{n} machines running"),
            ("mobile_data.download", "Download {size} over mobile data?"),
            (
                "storage.remaining",
                "{free} left. Machines may fail to save their disks.",
            ),
        ] {
            assert_eq!(android_text(key), Some(expected), "{key}");
        }
        assert_eq!(android_text("not.a.product.key"), None);
    }

    #[test]
    fn android_copy_can_ask_about_a_download_of_unknown_size() {
        assert_eq!(
            android_text("mobile_data.download_unknown"),
            Some("Download required files over mobile data?")
        );
    }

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

    #[test]
    fn no_two_variants_say_the_same_thing() {
        let mut all: Vec<_> = UiString::ALL.iter().map(|s| s.text()).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), UiString::ALL.len());
    }
}
