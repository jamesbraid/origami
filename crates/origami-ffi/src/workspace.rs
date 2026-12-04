//! Which machine each window shows, over the core's `Workspace`: thin
//! mirrors. Window ids are plain integers; the library window's is 0.

use origami_core::facade as f;
use std::sync::Arc;

/// The library window's id.
#[uniffi::export]
pub fn origami_library_window() -> u32 {
    f::WindowId::LIBRARY.0
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiWorkspaceRow {
    pub key: String,
    /// Running, paused or stopping.
    pub running: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiShown {
    /// The machine fills the library window's main area.
    Here,
    /// The machine is in this window; the main area says so.
    InWindow { window: u32 },
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiOpenedWindow {
    pub window: u32,
    /// False when the machine already had this window, which is to be raised.
    pub created: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMachineWindow {
    pub window: u32,
    pub key: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiRestored {
    pub selected: Option<String>,
    /// Machine windows to open, for machines that run now.
    pub windows: Vec<OrigamiMachineWindow>,
    pub sidebar: bool,
}

impl From<f::Shown> for OrigamiShown {
    fn from(s: f::Shown) -> Self {
        match s {
            f::Shown::Here => Self::Here,
            f::Shown::InWindow(w) => Self::InWindow { window: w.0 },
        }
    }
}

fn windows(v: Vec<f::WindowId>) -> Vec<u32> {
    v.into_iter().map(|w| w.0).collect()
}

/// The selection model the apps share, over the core's `Workspace`.
#[derive(uniffi::Object)]
pub struct OrigamiWorkspace(f::Workspace);

#[uniffi::export]
impl OrigamiWorkspace {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self(f::Workspace::new()))
    }

    /// The library listed these rows, in order. Returns the machine windows
    /// whose machines went, for the app to close.
    pub fn library_changed(&self, rows: Vec<OrigamiWorkspaceRow>) -> Vec<u32> {
        windows(
            self.0.library_changed(
                rows.into_iter()
                    .map(|r| f::WorkspaceRow {
                        key: r.key,
                        running: r.running,
                    })
                    .collect(),
            ),
        )
    }

    pub fn machine_removed(&self, key: String) -> Vec<u32> {
        windows(self.0.machine_removed(&key))
    }

    /// Forget every selection and window, for another library folder.
    pub fn reset(&self) -> Vec<u32> {
        windows(self.0.reset())
    }

    pub fn select(&self, window: u32, key: String) -> Option<OrigamiShown> {
        self.0.select(f::WindowId(window), &key).map(Into::into)
    }

    /// Select the machine in row `n`, counting from 1.
    pub fn select_index(&self, window: u32, n: u32) -> Option<OrigamiShown> {
        self.0
            .select_index(f::WindowId(window), n as usize)
            .map(Into::into)
    }

    /// Select the next (`delta` above 0) or previous running machine in row
    /// order, wrapping and skipping machines in other windows.
    pub fn step(&self, window: u32, delta: i32) -> Option<String> {
        self.0.step(f::WindowId(window), delta)
    }

    pub fn selection(&self, window: u32) -> Option<String> {
        self.0.selection(f::WindowId(window))
    }

    pub fn window_of(&self, key: String) -> Option<u32> {
        self.0.window_of(&key).map(|w| w.0)
    }

    pub fn machine_windows(&self) -> Vec<OrigamiMachineWindow> {
        self.0
            .machine_windows()
            .into_iter()
            .map(|(w, key)| OrigamiMachineWindow { window: w.0, key })
            .collect()
    }

    pub fn open_in_new_window(&self, key: String) -> Option<OrigamiOpenedWindow> {
        self.0
            .open_in_new_window(&key)
            .map(|o| OrigamiOpenedWindow {
                window: o.id.0,
                created: o.created,
            })
    }

    /// A machine window closed: the keys it held.
    pub fn close_window(&self, window: u32) -> Vec<String> {
        self.0.close_window(f::WindowId(window))
    }

    pub fn set_sidebar_shown(&self, shown: bool) {
        self.0.set_sidebar_shown(shown);
    }

    pub fn sidebar_shown(&self) -> bool {
        self.0.sidebar_shown()
    }

    /// The text to keep between launches.
    pub fn state(&self) -> String {
        self.0.state()
    }

    /// Apply kept text after the library is listed.
    pub fn restore(&self, text: String) -> OrigamiRestored {
        let r = self.0.restore(&text);
        OrigamiRestored {
            selected: r.selected,
            windows: r
                .windows
                .into_iter()
                .map(|(w, key)| OrigamiMachineWindow { window: w.0, key })
                .collect(),
            sidebar: r.sidebar,
        }
    }
}

/// A row's description for a machine open in a window of its own.
#[uniffi::export]
pub fn origami_row_in_own_window(description: String) -> String {
    f::row_in_own_window(&description)
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiOwnWindowPage {
    pub title: String,
    pub show: String,
    pub bring_back: String,
}

/// The library window's page for a selected machine that has a window of its own.
#[uniffi::export]
pub fn origami_in_own_window(name: String) -> OrigamiOwnWindowPage {
    let p = f::in_own_window(&name);
    OrigamiOwnWindowPage {
        title: p.title,
        show: p.show.into(),
        bring_back: p.bring_back.into(),
    }
}

/// What a screen reader hears when a shortcut changes the machine shown.
#[uniffi::export]
pub fn origami_showing(name: String, state: crate::OrigamiShownState) -> String {
    f::showing(&name, state.into())
}
