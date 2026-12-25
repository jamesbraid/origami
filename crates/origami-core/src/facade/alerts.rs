//! The words of alerts, toasts and empty states, which take a machine's name,
//! a count or the platform. The apps lay them out and write nothing of their own.

use super::commands::Platform;
use super::host_profile::HostProfile;
use super::shown::show_in_label;
use super::ui_text::UiString;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonRole {
    /// The answer that loses nothing; the default.
    Safe,
    Destructive,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertButton {
    pub label: String,
    pub role: ButtonRole,
}

/// Buttons are in the order to show them, the safe one first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub title: String,
    pub body: String,
    pub buttons: Vec<AlertButton>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlertKind {
    /// Quit with these machines running.
    QuitRunning {
        names: Vec<String>,
    },
    PowerOff {
        name: String,
    },
    Reset {
        name: String,
    },
    ForceQuit {
        name: String,
    },
    /// Closing the window of a machine that is up.
    CloseWindow {
        name: String,
    },
    /// A clean stop that did not finish; the answer is Force quit.
    PowerOffFailed {
        names: Vec<String>,
    },
    /// `disk_left` are disk images that stay where they are.
    Remove {
        name: String,
        disk_left: Vec<String>,
    },
    /// Taking a drive out of a machine; `name` is its title, such as `Disk 2`.
    DetachDrive {
        name: String,
    },
    /// Deleting a downloaded disk; `name` is its label.
    RemoveDownload {
        name: String,
    },
    /// Starting a machine with an engine's own `parts` in place of the recorded ones.
    StandIns {
        engine: String,
        parts: Vec<String>,
        /// Whether the machine is on another engine now.
        moves: bool,
    },
    FoldDrives {
        engine: String,
        drives: Vec<String>,
        /// Whether the machine is on another engine now.
        moves: bool,
    },
    /// Quitting while the disks of these machines are copied for a move.
    QuitCopying {
        names: Vec<String>,
    },
    /// Taking a module out; the rest are its row's.
    RemoveModule {
        title: String,
        processors: u32,
        cables: u32,
        remembers: bool,
    },
}

/// Where a removed machine goes, as the platform names it.
pub fn trash_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Windows => "Recycle Bin",
        _ => "Trash",
    }
}

pub fn alert(kind: &AlertKind, platform: Platform) -> Alert {
    use ButtonRole::*;
    let button = |label: &str, role| AlertButton {
        label: label.into(),
        role,
    };
    let cancel = || button(UiString::Cancel.text(), Cancel);
    let (title, mut body, buttons) = match kind {
        AlertKind::QuitRunning { names } if names.len() == 1 => (
            format!("Quit Origami while {} is running?", names[0]),
            format!(
                "{} can keep running without Origami, and you can reconnect later.",
                names[0]
            ),
            vec![
                button(UiString::KeepRunning.text(), Safe),
                button(UiString::PowerOff.text(), Destructive),
                cancel(),
            ],
        ),
        AlertKind::QuitRunning { names } => (
            format!("Quit Origami while {} machines are running?", names.len()),
            "They can keep running without Origami, and you can reconnect later.".into(),
            vec![
                button(UiString::KeepRunning.text(), Safe),
                button("Power off all", Destructive),
                cancel(),
            ],
        ),
        AlertKind::QuitCopying { names } => (
            "Quit Origami while disks are being copied?".into(),
            format!(
                "Origami is copying the disks of {}. If you quit, the copy stops, and you can start it again later.",
                names.join(", ")
            ),
            vec![cancel(), button("Stop and quit", Destructive)],
        ),
        AlertKind::PowerOff { name } => (
            format!("Power off {name}?"),
            "This is like pulling the power cord, so shut down IRIX first if it is running."
                .into(),
            vec![cancel(), button(UiString::PowerOff.text(), Destructive)],
        ),
        AlertKind::Reset { name } => (
            format!("Reset {name}?"),
            format!("{name} restarts as if its reset button was pressed."),
            vec![cancel(), button("Reset", Destructive)],
        ),
        AlertKind::ForceQuit { name } => (
            format!("Force quit {name}?"),
            "Changes not yet saved to its disk may be lost.".into(),
            vec![cancel(), button("Force quit", Destructive)],
        ),
        AlertKind::PowerOffFailed { names } => (
            match names.as_slice() {
                [one] => format!("{one} did not power off"),
                many => format!("{} machines did not power off", many.len()),
            },
            "A clean stop can take a while when a disk is saving its changes. Force quit ends the machine at once, and changes not yet saved to its disk may be lost."
                .into(),
            vec![cancel(), button("Force quit", Destructive)],
        ),
        AlertKind::CloseWindow { name } => (
            format!("Close {name}'s window?"),
            format!("{name} can keep running without a window."),
            vec![
                button(UiString::KeepRunning.text(), Safe),
                button(UiString::PowerOff.text(), Destructive),
                cancel(),
            ],
        ),
        AlertKind::Remove { name, .. } if HostProfile::for_platform(platform).guarded_removal => (
            format!("Delete {name}?"),
            "Its disks, firmware settings and everything in its folder are deleted. This can't be undone.".into(),
            vec![cancel(), button("Delete", Destructive)],
        ),
        AlertKind::Remove { name, .. } if platform == Platform::Windows => (
            format!("Delete {name}?"),
            "Its disks, firmware settings and everything in its folder go to the Recycle Bin, where you can restore them."
                .into(),
            vec![cancel(), button("Delete", Destructive)],
        ),
        AlertKind::Remove { name, .. } => (
            format!("Move {name} to the Trash?"),
            "Its disks, firmware settings and everything in its folder go with it. You can put it back from the Trash."
                .into(),
            vec![cancel(), button("Move to Trash", Destructive)],
        ),
        AlertKind::DetachDrive { name } => (
            format!("Detach {name}?"),
            "The machine stops using this drive. Its disk image is not deleted.".into(),
            vec![cancel(), button(UiString::Detach.text(), Destructive)],
        ),
        AlertKind::RemoveDownload { name } => (
            format!("Remove {name}?"),
            "The download is deleted from this computer. Machines made from it keep their own copies, and Origami downloads it again if you ask for it."
                .into(),
            vec![cancel(), button(UiString::Remove.text(), Destructive)],
        ),
        AlertKind::StandIns { engine, parts, moves } => (
            "Start with stand-ins?".into(),
            match moves {
                true => format!(
                    "IRIX sees {engine}'s own parts, not the ones this machine records: {}. If the machine starts, it moves to {engine} and stays there.",
                    parts.join(", ")
                ),
                false => format!(
                    "For this run IRIX sees {engine}'s own parts, not the ones this machine records: {}.",
                    parts.join(", ")
                ),
            },
            vec![cancel(), button(UiString::Start.text(), Destructive)],
        ),
        AlertKind::RemoveModule {
            title,
            processors,
            cables,
            remembers,
        } => {
            let count = |n: &u32, one: &str| match n {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {one}s")),
            };
            let goes = [count(processors, "CPU"), count(cables, "cable")];
            let goes: Vec<_> = goes.into_iter().flatten().collect();
            let mut said = vec![];
            if !goes.is_empty() {
                said.push(format!("This also removes {}.", goes.join(" and ")));
            }
            if *cables > 0 {
                said.push("Cables do not come back if you add the module again.".into());
            }
            if *remembers {
                said.push("What its firmware remembers stays in the machine's folder for a module at the same place.".into());
            }
            (
                format!("Remove {title}?"),
                said.join(" "),
                vec![cancel(), button(UiString::Remove.text(), Destructive)],
            )
        }
        AlertKind::FoldDrives {
            engine,
            drives,
            moves,
        } => (
            match moves {
                true => format!("Copy the disks and move to {engine}?"),
                false => "Copy the disks?".into(),
            },
            format!(
                "What IRIX wrote is kept apart from the disk image, where {engine} cannot read it. Origami copies both to a new image in the machine's folder, for: {}. This takes a while and as much space as the disk. The old image is not changed.",
                drives.join(", ")
            ),
            vec![cancel(), button(if *moves { "Copy and move" } else { "Copy" }, Destructive)],
        ),
    };
    if let AlertKind::Remove { disk_left, .. } = kind {
        match disk_left.as_slice() {
            [] => {}
            [file] => body.push_str(&format!(" Its disk image stays where it is: {file}.")),
            files => body.push_str(&format!(
                " Its disk images stay where they are: {}.",
                files.join(", ")
            )),
        }
    }
    Alert {
        title,
        body,
        buttons,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Upgraded {
        name: String,
    },
    Removed {
        name: String,
    },
    ScreenshotSaved,
    DiscEjected,
    /// The picture was resized to `name`, such as `Fit`.
    PictureSize {
        name: String,
    },
    ScreenReady,
    /// A machine the person is not looking at ended by itself; the action shows it.
    StoppedUnexpectedly {
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    /// A button on the toast, such as `Show in Finder`.
    pub action: Option<String>,
}

pub fn toast(kind: &ToastKind, platform: Platform) -> Toast {
    let (text, action) = match kind {
        ToastKind::Upgraded { name } => (format!("{name} upgraded"), None),
        ToastKind::Removed { name } if HostProfile::for_platform(platform).guarded_removal => {
            (format!("{name} deleted"), None)
        }
        ToastKind::Removed { name } => (
            format!("{name} moved to the {}", trash_name(platform)),
            None,
        ),
        ToastKind::ScreenshotSaved => ("Screenshot saved".into(), Some(show_in_label(platform))),
        ToastKind::DiscEjected => ("Disc ejected".into(), None),
        ToastKind::PictureSize { name } => (format!("Picture size: {name}"), None),
        ToastKind::ScreenReady => (
            "The screen is ready".into(),
            Some(super::surface::show_screen(platform).into()),
        ),
        ToastKind::StoppedUnexpectedly { name } => {
            (format!("{name} stopped unexpectedly"), Some("Show".into()))
        }
    };
    Toast { text, action }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyKind {
    NoMachines,
    NoneSelected,
    NoSharedFolders,
    NoDownloadedDisks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyState {
    pub title: &'static str,
    pub sentence: &'static str,
    pub button: Option<&'static str>,
}

pub fn empty_state(kind: EmptyKind) -> EmptyState {
    let (title, sentence, button) = match kind {
        EmptyKind::NoMachines => (
            "No machines yet",
            "Create one to start using Origami.",
            Some(UiString::NewMachine.text()),
        ),
        EmptyKind::NoneSelected => ("Choose a machine", "Pick one in the library.", None),
        EmptyKind::NoSharedFolders => (
            "No shared folders",
            "Share a folder to use it from IRIX.",
            Some(UiString::ShareAFolder.text()),
        ),
        EmptyKind::NoDownloadedDisks => (
            UiString::NoDownloadedDisks.text(),
            "Ready-made disks you download appear here.",
            None,
        ),
    };
    EmptyState {
        title,
        sentence,
        button,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(a: &Alert) -> Vec<&str> {
        a.buttons.iter().map(|b| b.label.as_str()).collect()
    }

    #[test]
    fn quitting_with_one_or_many_running_names_what_stays() {
        let one = alert(
            &AlertKind::QuitRunning {
                names: vec!["fuel".into()],
            },
            Platform::Macos,
        );
        assert_eq!(one.title, "Quit Origami while fuel is running?");
        assert_eq!(labels(&one), ["Keep running", "Power off", "Cancel"]);
        assert_eq!(one.buttons[0].role, ButtonRole::Safe);
        let many = alert(
            &AlertKind::QuitRunning {
                names: vec!["a".into(), "b".into()],
            },
            Platform::Macos,
        );
        assert_eq!(many.title, "Quit Origami while 2 machines are running?");
        assert_eq!(labels(&many)[1], "Power off all");
    }

    #[test]
    fn the_destructive_alerts_put_cancel_first() {
        let n = || "fuel".to_string();
        for kind in [
            AlertKind::PowerOff { name: n() },
            AlertKind::Reset { name: n() },
            AlertKind::ForceQuit { name: n() },
        ] {
            let a = alert(&kind, Platform::Linux);
            assert_eq!(a.buttons[0].role, ButtonRole::Cancel, "{kind:?}");
            assert_eq!(a.buttons[1].role, ButtonRole::Destructive, "{kind:?}");
        }
    }

    #[test]
    fn removing_says_trash_or_recycle_bin_and_any_disk_left_behind() {
        let kind = AlertKind::Remove {
            name: "fuel".into(),
            disk_left: vec!["/disks/irix.chd".into()],
        };
        let mac = alert(&kind, Platform::Macos);
        assert_eq!(mac.title, "Move fuel to the Trash?");
        assert_eq!(labels(&mac), ["Cancel", "Move to Trash"]);
        assert!(mac.body.ends_with("stays where it is: /disks/irix.chd."));
        let two = AlertKind::Remove {
            name: "fuel".into(),
            disk_left: vec!["/a.img".into(), "/b.img".into()],
        };
        assert!(alert(&two, Platform::Linux)
            .body
            .ends_with("Its disk images stay where they are: /a.img, /b.img."));
        let win = alert(&kind, Platform::Windows);
        assert_eq!(win.title, "Delete fuel?");
        assert_eq!(labels(&win), ["Cancel", "Delete"]);
        assert!(win.body.contains("Recycle Bin"));
    }

    #[test]
    fn detaching_a_drive_and_removing_a_download_ask_first() {
        let drive = alert(
            &AlertKind::DetachDrive {
                name: "Disk 2".into(),
            },
            Platform::Linux,
        );
        assert_eq!(drive.title, "Detach Disk 2?");
        assert_eq!(labels(&drive), ["Cancel", "Detach"]);
        let download = alert(
            &AlertKind::RemoveDownload {
                name: "IRIX 6.5.22".into(),
            },
            Platform::Linux,
        );
        assert_eq!(labels(&download), ["Cancel", "Remove"]);
        for a in [&drive, &download] {
            assert_eq!(a.buttons[0].role, ButtonRole::Cancel);
            assert_eq!(a.buttons[1].role, ButtonRole::Destructive);
        }
    }

    #[test]
    fn closing_a_machine_window_offers_keep_running_power_off_and_cancel() {
        let a = alert(
            &AlertKind::CloseWindow { name: "a".into() },
            Platform::Linux,
        );
        assert_eq!(a.title, "Close a's window?");
        assert_eq!(a.body, "a can keep running without a window.");
        assert_eq!(labels(&a), ["Keep running", "Power off", "Cancel"]);
    }

    #[test]
    fn a_power_off_that_did_not_finish_offers_force_quit() {
        let one = alert(
            &AlertKind::PowerOffFailed {
                names: vec!["Fuel".into()],
            },
            Platform::Linux,
        );
        assert_eq!(one.title, "Fuel did not power off");
        assert_eq!(labels(&one), ["Cancel", "Force quit"]);
        let two = AlertKind::PowerOffFailed {
            names: vec!["a".into(), "b".into()],
        };
        assert_eq!(
            alert(&two, Platform::Linux).title,
            "2 machines did not power off"
        );
    }

    #[test]
    fn toasts_name_the_platforms_own_places() {
        assert_eq!(
            toast(
                &ToastKind::PictureSize { name: "Fit".into() },
                Platform::Linux
            )
            .text,
            "Picture size: Fit"
        );
        let removed = ToastKind::Removed {
            name: "fuel".into(),
        };
        assert_eq!(
            toast(&removed, Platform::Windows).text,
            "fuel moved to the Recycle Bin"
        );
        assert_eq!(
            toast(&ToastKind::ScreenshotSaved, Platform::Linux)
                .action
                .as_deref(),
            Some("Show in Files")
        );
        assert_eq!(toast(&ToastKind::DiscEjected, Platform::Linux).action, None);
        let ready = toast(&ToastKind::ScreenReady, Platform::Linux);
        assert_eq!(
            (ready.text.as_str(), ready.action.as_deref()),
            ("The screen is ready", Some("Show screen"))
        );
        let ended = toast(
            &ToastKind::StoppedUnexpectedly {
                name: "fuel".into(),
            },
            Platform::Linux,
        );
        assert_eq!(
            (ended.text.as_str(), ended.action.as_deref()),
            ("fuel stopped unexpectedly", Some("Show"))
        );
    }

    #[test]
    fn an_empty_library_offers_a_new_machine() {
        assert_eq!(
            empty_state(EmptyKind::NoMachines).button,
            Some("New machine")
        );
        assert_eq!(empty_state(EmptyKind::NoneSelected).button, None);
    }
}
