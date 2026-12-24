//! The Modules page of a machine's settings.

use super::*;

/// What the page shows. The core words every line of it.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiModulePane {
    pub modules: Vec<OrigamiModuleRow>,
    pub cables: Vec<OrigamiCableRow>,
    /// The types a new module can have.
    pub kinds: Vec<OrigamiModuleKind>,
    /// The ports a new cable can join.
    pub free_ports: Vec<String>,
    /// Whether the machine has the cables SGI gave one like it.
    pub standard_cables: bool,
    /// Whether two ports are free for another cable.
    pub can_add_cable: bool,
    /// What the last change left behind.
    pub notes: Vec<String>,
    /// Why the last change was refused, where no row says it.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiModuleRow {
    pub at: String,
    pub kind: String,
    pub title: String,
    /// Why the last change was refused, or the node boards where there are
    /// several; may be empty.
    pub detail: String,
    /// The processors on each node board: `4,2`, empty without node boards.
    pub counts: String,
    /// What goes with the module, for the question before it is removed.
    pub processors: u32,
    pub cables: u32,
    /// Whether its firmware keeps something in the machine's folder.
    pub remembers: bool,
    pub refused: bool,
    /// What a screen reader says for its Remove button.
    pub remove: String,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiCableRow {
    pub one: String,
    pub other: String,
    pub title: String,
    /// Why the last change was refused; may be empty.
    pub detail: String,
    pub refused: bool,
    /// What a screen reader says for its Remove button.
    pub remove: String,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiModuleKind {
    pub id: String,
    pub name: String,
    pub has_boards: bool,
}

/// What a person enters for a module.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiModuleEntry {
    /// Where the module being changed is now; none for a new one.
    pub from: Option<String>,
    pub kind: String,
    pub at: String,
    pub counts: String,
}

/// One change made on the page.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiModuleAction {
    Save { entry: OrigamiModuleEntry },
    Remove { at: String },
    Connect { one: String, other: String },
    Disconnect { one: String, other: String },
    StandardCables,
}

impl From<f::ModulePane> for OrigamiModulePane {
    fn from(pane: f::ModulePane) -> Self {
        let module = |row: f::ModuleRow| OrigamiModuleRow {
            at: row.at,
            kind: row.kind,
            title: row.title,
            detail: row.detail,
            counts: row.counts,
            processors: row.processors,
            cables: row.cables,
            remembers: row.remembers,
            refused: row.refused,
            remove: row.remove,
        };
        let cable = |row: f::CableRow| {
            let [one, other] = row.ends;
            OrigamiCableRow {
                one,
                other,
                title: row.title,
                detail: row.detail,
                refused: row.refused,
                remove: row.remove,
            }
        };
        let kind = |kind: f::ModuleKind| OrigamiModuleKind {
            id: kind.id,
            name: kind.name,
            has_boards: kind.has_boards,
        };
        Self {
            modules: pane.modules.into_iter().map(module).collect(),
            cables: pane.cables.into_iter().map(cable).collect(),
            kinds: pane.kinds.into_iter().map(kind).collect(),
            free_ports: pane.free_ports,
            standard_cables: pane.standard_cables,
            can_add_cable: pane.can_add_cable,
            notes: pane.notes,
            problem: pane.problem,
        }
    }
}

impl From<OrigamiModuleEntry> for f::ModuleEntry {
    fn from(entry: OrigamiModuleEntry) -> Self {
        Self {
            from: entry.from,
            kind: entry.kind,
            at: entry.at,
            counts: entry.counts,
        }
    }
}

impl From<OrigamiModuleAction> for f::ModuleAction {
    fn from(action: OrigamiModuleAction) -> Self {
        match action {
            OrigamiModuleAction::Save { entry } => Self::Save(entry.into()),
            OrigamiModuleAction::Remove { at } => Self::Remove(at),
            OrigamiModuleAction::Connect { one, other } => Self::Connect([one, other]),
            OrigamiModuleAction::Disconnect { one, other } => Self::Disconnect([one, other]),
            OrigamiModuleAction::StandardCables => Self::StandardCables,
        }
    }
}

/// Whether `entry` says all that a module of `kind` needs.
#[uniffi::export]
pub fn origami_module_complete(kind: OrigamiModuleKind, entry: OrigamiModuleEntry) -> bool {
    let kind = f::ModuleKind {
        id: kind.id,
        name: kind.name,
        has_boards: kind.has_boards,
    };
    kind.complete(&entry.into())
}

#[uniffi::export]
impl OrigamiMachine {
    /// What the Modules page shows, or none where the machine's engine cannot
    /// change its modules. Runs the engine's program: off the UI thread.
    pub fn module_pane(&self) -> Res<Option<OrigamiModulePane>> {
        Ok(self.0.module_pane()?.map(Into::into))
    }

    /// Make one change and return the page as it then is. One the engine
    /// refuses changes nothing, and the page says why. Off the UI thread.
    pub fn change_modules(&self, action: OrigamiModuleAction) -> Res<Option<OrigamiModulePane>> {
        Ok(self.0.change_modules(action.into())?.map(Into::into))
    }
}
