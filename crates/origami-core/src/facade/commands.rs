//! Menu and toolbar commands as data: what a front end builds its menus from.
//! Titles are English; a front end localises by `id`.

use super::machine::MachineState;
use super::ui_text::UiString;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Windows,
    Linux,
    Android,
}

impl Platform {
    /// The platform this build runs on.
    pub const fn host() -> Self {
        if cfg!(target_os = "android") {
            Platform::Android
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

/// When a command is available, in terms of the selected machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnabledWhen {
    Always,
    /// A machine is selected, in any state.
    MachineSelected,
    /// Selected and this core is not running it: `NotRunning`, `Exited` or
    /// `LeftRunning` (where start attaches).
    MachineStopped,
    /// Selected and `Starting`, which can still be cancelled.
    MachineStarting,
    /// Selected and running, paused or stopping.
    MachineLive,
    /// Selected and `Running`.
    MachineRunning,
    MachinePaused,
}

impl EnabledWhen {
    /// Whether the command is available when the selected machine is in
    /// `state`, or no machine is selected (None).
    pub fn holds(self, state: Option<MachineState>) -> bool {
        use MachineState::*;
        match (self, state) {
            (EnabledWhen::Always, _) => true,
            (_, None) => false,
            (EnabledWhen::MachineSelected, Some(_)) => true,
            (EnabledWhen::MachineStopped, Some(s)) => {
                matches!(s, NotRunning | Exited | LeftRunning)
            }
            (EnabledWhen::MachineStarting, Some(s)) => s == Starting,
            (EnabledWhen::MachineLive, Some(s)) => matches!(s, Running | Paused | Stopping),
            (EnabledWhen::MachineRunning, Some(s)) => s == Running,
            (EnabledWhen::MachinePaused, Some(s)) => s == Paused,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub platform: Platform,
    /// `Cmd+N`, `Ctrl+Shift+Q`: modifiers, then one key, joined by `+`.
    pub accelerator: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// Stable: `machine.start`.
    pub id: String,
    pub title: String,
    /// What it does, in a few words; [`Command::tooltip`] adds its shortcut.
    pub help: String,
    pub enabled_when: EnabledWhen,
    pub shortcuts: Vec<Shortcut>,
}

impl Command {
    /// The tooltip, ending with the shortcut where `platform` has one.
    pub fn tooltip(&self, platform: Platform) -> String {
        match self.shortcuts.iter().find(|s| s.platform == platform) {
            Some(s) => format!("{} ({})", self.help, display_keys(platform, &s.accelerator)),
            None => self.help.clone(),
        }
    }
}

/// An accelerator as the platform writes it: `⌥⌘P` on macOS, as given elsewhere.
pub fn display_keys(platform: Platform, accelerator: &str) -> String {
    if platform != Platform::Macos {
        return accelerator.to_string();
    }
    let parts: Vec<&str> = accelerator.split('+').collect();
    let (key, mods) = parts.split_last().expect("split gives one part");
    let key = if *key == "Backspace" { "⌫" } else { key };
    let mut out = String::new();
    for (name, glyph) in [("Ctrl", "⌃"), ("Alt", "⌥"), ("Shift", "⇧"), ("Cmd", "⌘")] {
        if mods.contains(&name) {
            out.push_str(glyph);
        }
    }
    out + key
}

fn command(
    id: &str,
    title: &str,
    help: &str,
    enabled_when: EnabledWhen,
    keys: [&str; 3],
) -> Command {
    let platforms = [
        Platform::Macos,
        Platform::Windows,
        Platform::Linux,
        Platform::Android,
    ];
    let android = match id {
        "window.next-machine" => "Ctrl+Tab",
        "window.previous-machine" => "Ctrl+Shift+Tab",
        "app.quit" => "",
        _ => keys[2],
    };
    Command {
        id: id.into(),
        title: title.into(),
        help: help.into(),
        enabled_when,
        shortcuts: platforms
            .into_iter()
            .zip([keys[0], keys[1], keys[2], android])
            .filter(|(_, accelerator)| !accelerator.is_empty())
            .map(|(platform, accelerator)| Shortcut {
                platform,
                accelerator: accelerator.into(),
            })
            .collect(),
    }
}

pub(crate) fn table() -> Vec<Command> {
    commands_for(Platform::host())
}

/// The command table as `platform` words it, which differs only in Remove.
pub fn commands_for(platform: Platform) -> Vec<Command> {
    use EnabledWhen::*;
    let remove = if matches!(platform, Platform::Windows | Platform::Android) {
        ("Delete…", "Delete this machine")
    } else {
        ("Move to Trash…", "Move this machine to the Trash")
    };
    vec![
        command(
            "machine.new",
            "New machine",
            "Make a new machine",
            Always,
            ["Cmd+N", "Ctrl+N", "Ctrl+N"],
        ),
        command(
            "machine.start",
            "Start",
            "Start the machine",
            MachineStopped,
            ["Cmd+R", "Ctrl+Shift+R", "Ctrl+Shift+R"],
        ),
        // Not enabled while Starting: the engine's launch cannot be aborted and
        // there is no session to stop until it returns. Cancel the Start instead.
        command(
            "machine.stop",
            UiString::PowerOff.text(),
            "Power off the machine",
            MachineLive,
            ["Alt+Cmd+P", "Ctrl+Shift+P", "Ctrl+Shift+P"],
        ),
        // Force quit and reset have no shortcut: they always confirm.
        command(
            "machine.cancel-start",
            UiString::CancelStart.text(),
            "Stop starting the machine",
            MachineStarting,
            ["", "", ""],
        ),
        command(
            "machine.force-quit",
            "Force quit",
            "End the machine at once",
            MachineLive,
            ["", "", ""],
        ),
        command(
            "machine.reset",
            UiString::Reset.text(),
            "Restart the machine as if its reset button was pressed",
            MachineRunning,
            ["", "", ""],
        ),
        command(
            "machine.eject-cd",
            "Eject CD",
            "Eject the CD",
            MachineSelected,
            ["Cmd+E", "Ctrl+Shift+E", "Ctrl+Shift+E"],
        ),
        command(
            "view.console",
            super::surface::show_console(platform),
            "Switch this machine between the screen and the console",
            MachineLive,
            ["Alt+Cmd+C", "Ctrl+Shift+O", "Ctrl+Shift+O"],
        ),
        command(
            "view.console-panel",
            super::surface::console_panel_title(false, platform),
            "Show the console below the screen",
            MachineLive,
            ["", "", ""],
        ),
        command(
            "window.console",
            super::surface::console_in_new_window(platform),
            "Open the console in a window of its own",
            MachineLive,
            ["", "", ""],
        ),
        command(
            "window.diagnostics",
            "Diagnostics",
            "Show the versions, this computer and how the machine is doing",
            Always,
            ["Alt+Cmd+L", "Ctrl+Shift+L", "Ctrl+Shift+L"],
        ),
        command(
            "machine.settings",
            "Settings",
            "Change this machine's settings",
            MachineSelected,
            ["Cmd+I", "Ctrl+Shift+I", "Ctrl+Shift+I"],
        ),
        command(
            "machine.install-irix",
            "Install IRIX…",
            "Install IRIX from discs",
            MachineStopped,
            ["", "", ""],
        ),
        command(
            "machine.pause",
            "Pause",
            "Pause the machine",
            MachineRunning,
            ["Cmd+P", "Ctrl+P", "Ctrl+P"],
        ),
        command(
            "machine.resume",
            UiString::Resume.text(),
            "Resume the machine",
            MachinePaused,
            ["Cmd+P", "Ctrl+P", "Ctrl+P"],
        ),
        // The word swaps to Unmute while muted; each front end keeps that state.
        command(
            "machine.mute",
            UiString::Mute.text(),
            "Silence the machine's sound, or bring it back",
            MachineLive,
            ["", "", ""],
        ),
        command(
            "machine.release-keys",
            "Release keys",
            "Let go of every key the machine thinks is held",
            MachineLive,
            ["Cmd+Shift+K", "Ctrl+Shift+K", "Ctrl+Shift+K"],
        ),
        command(
            "machine.capture-mouse",
            UiString::CaptureMouse.text(),
            "Send the mouse to the machine",
            MachineRunning,
            ["", "", ""],
        ),
        command(
            "machine.screenshot",
            "Screenshot",
            "Save a picture of the screen",
            MachineRunning,
            ["Cmd+Shift+3", "", ""],
        ),
        command(
            "machine.remove",
            remove.0,
            remove.1,
            MachineStopped,
            ["Cmd+Backspace", "Delete", "Delete"],
        ),
        command(
            "window.library",
            "Library",
            "Show or hide the library",
            Always,
            ["Shift+Cmd+L", "F9", "F9"],
        ),
        command(
            "window.next-machine",
            "Show next running machine",
            "Show the next running machine",
            Always,
            ["Ctrl+Tab", "Ctrl+Shift+Page Down", "Ctrl+Shift+Page Down"],
        ),
        command(
            "window.previous-machine",
            "Show previous running machine",
            "Show the previous running machine",
            Always,
            ["Ctrl+Shift+Tab", "Ctrl+Shift+Page Up", "Ctrl+Shift+Page Up"],
        ),
        // One row for nine shortcuts: the apps bind the digits themselves.
        command(
            "window.show-machine",
            "Show machine 1 to 9",
            "Show the machine in that place in the library",
            Always,
            ["Cmd+1 to 9", "Ctrl+Shift+1 to 9", "Ctrl+Shift+1 to 9"],
        ),
        command(
            "window.open-in-new-window",
            UiString::OpenInNewWindow.text(),
            "Show the machine in a window of its own",
            MachineSelected,
            ["", "", ""],
        ),
        command(
            "view.cpu-load",
            UiString::CpuLoad.text(),
            UiString::ShowOrHideTheEmulated.text(),
            MachineLive,
            ["", "", ""],
        ),
        command(
            "view.shortcuts",
            UiString::KeyboardShortcuts.text(),
            "Show the keyboard shortcuts",
            Always,
            ["", "", "Ctrl+?"],
        ),
        command(
            "app.quit",
            "Quit",
            "Quit Origami",
            Always,
            ["Cmd+Q", "Alt+F4", "Ctrl+Q"],
        ),
        // The View commands, one id each and the macOS words everywhere.
        command(
            "view.fit",
            "Fit to window",
            "Fill the window with the picture, keeping its shape",
            MachineRunning,
            ["Alt+Cmd+9", "Ctrl+9", "Ctrl+9"],
        ),
        command(
            "view.actual-size",
            UiString::ActualSize.text(),
            "Show one device pixel for each pixel the machine draws",
            MachineRunning,
            ["Cmd+0", "Ctrl+0", "Ctrl+0"],
        ),
        command(
            "view.scale-1x",
            "Scale 1×",
            "Show one point for each pixel the machine draws",
            MachineRunning,
            ["Alt+Cmd+1", "Ctrl+Alt+1", "Ctrl+Alt+1"],
        ),
        command(
            "view.scale-2x",
            "Scale 2×",
            "Show two points for each pixel the machine draws",
            MachineRunning,
            ["Alt+Cmd+2", "Ctrl+Alt+2", "Ctrl+Alt+2"],
        ),
        command(
            "machine.follow-mouse",
            UiString::FollowMyMouse.text(),
            "Move the pointer into the machine without capturing it",
            MachineRunning,
            ["", "", ""],
        ),
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutItem {
    pub label: String,
    pub keys: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutGroup {
    pub title: String,
    pub items: Vec<ShortcutItem>,
}

/// The keyboard shortcuts window's content: the release keys first, then the
/// commands that have a shortcut on `platform`, then the console's keys.
pub fn shortcut_groups(platform: Platform) -> Vec<ShortcutGroup> {
    let table = commands_for(platform);
    let item = |label: &str, keys: &str| ShortcutItem {
        label: label.into(),
        keys: keys.into(),
    };
    let from = |ids: &[&str]| -> Vec<ShortcutItem> {
        ids.iter()
            .filter_map(|id| {
                let c = table.iter().find(|c| c.id == *id)?;
                let s = c.shortcuts.iter().find(|s| s.platform == platform)?;
                Some(item(
                    c.title.trim_end_matches('…'),
                    &display_keys(platform, &s.accelerator),
                ))
            })
            .collect()
    };
    let window_items = || {
        let mut items = from(&[
            "window.library",
            "window.next-machine",
            "window.previous-machine",
            "window.show-machine",
            "window.open-in-new-window",
            "machine.new",
            "app.quit",
        ]);
        if platform == Platform::Android {
            if let Some(index) = items
                .iter()
                .position(|item| item.keys == "Ctrl+Shift+1 to 9")
            {
                items.splice(
                    index..=index,
                    (1..=9).map(|number| {
                        item(
                            &format!("Show machine {number}"),
                            &format!("Ctrl+Shift+{number}"),
                        )
                    }),
                );
            }
        }
        items
    };
    let release = if platform == Platform::Macos {
        "⌃⌥"
    } else {
        "Ctrl+Alt"
    };
    let (copy, paste) = if platform == Platform::Macos {
        ("⌘C", "⌘V")
    } else {
        ("Ctrl+Shift+C", "Ctrl+Shift+V")
    };
    let group = |title: &str, items| ShortcutGroup {
        title: title.into(),
        items,
    };
    vec![
        group("Mouse", vec![item("Release the mouse", release)]),
        group(
            "Machine",
            from(&[
                "machine.start",
                "machine.stop",
                "machine.pause",
                "machine.eject-cd",
                "machine.screenshot",
                "machine.settings",
                "machine.remove",
            ]),
        ),
        group("View", from(&["view.console", "view.shortcuts"])),
        group("Window", window_items()),
        group(
            "Console",
            vec![
                item(UiString::Copy.text(), copy),
                item("Paste", paste),
                item("Scroll back", "Shift+Page Up"),
            ],
        ),
    ]
    .into_iter()
    .filter(|g| !g.items.is_empty())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_help_and_the_tooltip_ends_with_its_shortcut() {
        for c in commands_for(Platform::Macos) {
            assert!(!c.help.is_empty(), "{}", c.id);
        }
        let start = commands_for(Platform::Macos)
            .into_iter()
            .find(|c| c.id == "machine.start")
            .unwrap();
        assert_eq!(start.tooltip(Platform::Macos), "Start the machine (⌘R)");
        assert_eq!(
            start.tooltip(Platform::Linux),
            "Start the machine (Ctrl+Shift+R)"
        );
        let capture = commands_for(Platform::Linux)
            .into_iter()
            .find(|c| c.id == "machine.capture-mouse")
            .unwrap();
        assert_eq!(
            capture.tooltip(Platform::Linux),
            "Send the mouse to the machine"
        );
    }

    #[test]
    fn no_command_talks_of_tabs_or_merging_windows() {
        for p in [Platform::Macos, Platform::Windows, Platform::Linux] {
            for c in commands_for(p) {
                for text in [&c.title, &c.help] {
                    let low = text.to_lowercase();
                    assert!(
                        !low.contains("tab") && !low.contains("merge"),
                        "{}: {text}",
                        c.id
                    );
                }
            }
        }
    }

    #[test]
    fn remove_is_move_to_trash_except_on_windows() {
        let title = |p| {
            commands_for(p)
                .into_iter()
                .find(|c| c.id == "machine.remove")
                .map(|c| (c.title, c.enabled_when))
                .unwrap()
        };
        assert_eq!(title(Platform::Macos).0, "Move to Trash…");
        assert_eq!(title(Platform::Linux).0, "Move to Trash…");
        assert_eq!(title(Platform::Windows).0, "Delete…");
        assert!(!title(Platform::Linux).1.holds(Some(MachineState::Running)));
        assert!(title(Platform::Linux)
            .1
            .holds(Some(MachineState::NotRunning)));
    }

    #[test]
    fn the_shortcuts_window_leads_with_the_release_keys() {
        let mac = shortcut_groups(Platform::Macos);
        assert_eq!(mac[0].title, "Mouse");
        assert_eq!(mac[0].items[0].keys, "⌃⌥");
        let titles: Vec<_> = mac.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Mouse", "Machine", "View", "Window", "Console"]);
        let power = mac[1]
            .items
            .iter()
            .find(|i| i.label == "Power off")
            .unwrap();
        assert_eq!(power.keys, "⌥⌘P");
        let linux = shortcut_groups(Platform::Linux);
        let titles: Vec<_> = linux.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Mouse", "Machine", "View", "Window", "Console"]);
        assert_eq!(linux[2].items[0].label, "Show console");
        assert_eq!(linux[2].items[1].keys, "Ctrl+?");
        assert_eq!(linux[0].items[0].keys, "Ctrl+Alt");
    }

    #[test]
    fn android_shortcut_catalog_lists_numbered_machines_without_quit() {
        let groups = shortcut_groups(Platform::Android);
        let items: Vec<_> = groups.iter().flat_map(|group| &group.items).collect();
        for number in 1..=9 {
            assert!(items
                .iter()
                .any(|item| item.label == format!("Show machine {number}")
                    && item.keys == format!("Ctrl+Shift+{number}")));
        }
        assert!(items.iter().any(|item| item.keys == "Ctrl+Shift+Tab"));
        assert!(!items.iter().any(|item| item.keys == "Ctrl+Q"));
        assert!(!items.iter().any(|item| item.keys == "Ctrl+Shift+1 to 9"));
        let desktop = shortcut_groups(Platform::Linux);
        assert!(desktop
            .iter()
            .flat_map(|group| &group.items)
            .any(|item| item.keys == "Ctrl+Shift+1 to 9"));
    }

    #[test]
    fn android_next_machine_uses_ctrl_tab_and_preserves_desktop_shortcuts() {
        let next = commands_for(Platform::Android)
            .into_iter()
            .find(|command| command.id == "window.next-machine")
            .unwrap();
        let shortcut = |platform| {
            next.shortcuts
                .iter()
                .find(|shortcut| shortcut.platform == platform)
                .map(|shortcut| shortcut.accelerator.as_str())
        };
        assert_eq!(shortcut(Platform::Android), Some("Ctrl+Tab"));
        assert_eq!(shortcut(Platform::Macos), Some("Ctrl+Tab"));
        assert_eq!(shortcut(Platform::Windows), Some("Ctrl+Shift+Page Down"));
        assert_eq!(shortcut(Platform::Linux), Some("Ctrl+Shift+Page Down"));
        assert!(shortcut_groups(Platform::Android)
            .iter()
            .flat_map(|group| &group.items)
            .any(|item| item.label == "Show next running machine" && item.keys == "Ctrl+Tab"));
    }

    #[test]
    fn no_command_repeats_a_shortcut_on_one_platform_but_pause_and_resume() {
        for p in [
            Platform::Macos,
            Platform::Windows,
            Platform::Linux,
            Platform::Android,
        ] {
            let mut seen = std::collections::HashMap::new();
            for c in commands_for(p) {
                for s in c.shortcuts.iter().filter(|s| s.platform == p) {
                    if let Some(other) = seen.insert(s.accelerator.clone(), c.id.clone()) {
                        let pair = [other.as_str(), c.id.as_str()];
                        assert!(
                            pair.contains(&"machine.pause") && pair.contains(&"machine.resume"),
                            "{p:?} {}: {other} and {}",
                            s.accelerator,
                            c.id
                        );
                    }
                }
            }
        }
    }
}
