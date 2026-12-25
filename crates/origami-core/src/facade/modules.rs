//! What the Modules page of a machine's settings shows and does.

use super::error::{CoreError, CoreResult, ErrorKind};
use super::UiString;
use crate::modules::{describe_one, ModuleEdit, ModuleSettings};
use crate::{Change, Line, ModuleChange};
use origami_machine::describe::{self, ModuleType, Problem};
use origami_machine::Module;

/// The page. A machine with nothing to change has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModulePane {
    pub modules: Vec<ModuleRow>,
    pub cables: Vec<CableRow>,
    /// The types a new module can have.
    pub kinds: Vec<ModuleKind>,
    /// The ports without a cable.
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleRow {
    pub at: String,
    pub kind: String,
    pub title: String,
    /// Why the last change was refused, or the node boards where there are several.
    pub detail: String,
    /// The processors on each node board: `4,2`, empty without node boards.
    pub counts: String,
    /// What goes with the module, for [`AlertKind::RemoveModule`](super::AlertKind::RemoveModule).
    pub processors: u32,
    pub cables: u32,
    pub remembers: bool,
    pub refused: bool,
    /// What a screen reader says for its Remove button.
    pub remove: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CableRow {
    pub ends: [String; 2],
    pub title: String,
    /// Why the last change was refused.
    pub detail: String,
    pub refused: bool,
    /// What a screen reader says for its Remove button.
    pub remove: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleKind {
    pub id: String,
    pub name: String,
    pub has_boards: bool,
}

/// What a person enters for a module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleEntry {
    /// Where the module being changed is now; none for a new one.
    pub from: Option<String>,
    pub kind: String,
    pub at: String,
    pub counts: String,
}

/// One change made on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleAction {
    Save(ModuleEntry),
    Remove(String),
    Connect([String; 2]),
    Disconnect([String; 2]),
    StandardCables,
}

impl ModuleKind {
    /// Whether `entry` says all that a module of this type needs.
    pub fn complete(&self, entry: &ModuleEntry) -> bool {
        !entry.at.trim().is_empty() && (!self.has_boards || counts(&entry.counts).is_some())
    }
}

fn counts(text: &str) -> Option<Vec<u32>> {
    let counts = text.split(',').map(|count| count.trim().parse().ok());
    counts.collect()
}

impl ModuleSettings {
    pub(super) fn pane(&self, problems: Vec<Problem>) -> ModulePane {
        let used = |port: &String| self.cables.iter().any(|cable| cable.ends.contains(port));
        let free_ports: Vec<_> = self.ports().into_iter().filter(|p| !used(p)).collect();
        let row = |module: &Module| {
            let its = |end: &String| end.split('/').next() == Some(&module.at);
            let cables = self.cables.iter().filter(|c| c.ends.iter().any(its));
            let remembers = self.remembering.contains(&module.at);
            row(module, cables.count() as u32, remembers)
        };
        let mut pane = ModulePane {
            modules: self.modules.iter().map(row).collect(),
            cables: self
                .cables
                .iter()
                .map(|cable| cable_row(&cable.ends))
                .collect(),
            kinds: self.types.iter().map(kind).collect(),
            can_add_cable: free_ports.len() > 1,
            free_ports,
            standard_cables: self.standard_cables,
            notes: vec![],
            problem: None,
        };
        for problem in problems {
            pane.place(problem);
        }
        pane
    }

    fn edits(&self, action: ModuleAction) -> CoreResult<Vec<ModuleEdit>> {
        Ok(vec![match action {
            ModuleAction::Save(entry) => return self.save(entry),
            ModuleAction::Remove(at) => ModuleEdit::Remove(at),
            ModuleAction::Connect(ends) => ModuleEdit::Connect(ends),
            ModuleAction::Disconnect(ends) => ModuleEdit::Disconnect(ends),
            ModuleAction::StandardCables => ModuleEdit::StandardCables,
        }])
    }

    fn save(&self, entry: ModuleEntry) -> CoreResult<Vec<ModuleEdit>> {
        let kind = self
            .types
            .iter()
            .map(kind)
            .find(|kind| kind.id == entry.kind);
        let kind = kind.filter(|kind| kind.complete(&entry)).ok_or_else(|| {
            CoreError::new(
                ErrorKind::Invalid,
                "The module needs a type, a location and its processors.",
            )
        })?;
        let old = self
            .modules
            .iter()
            .find(|module| Some(&module.at) == entry.from.as_ref());
        let to = entry.at.trim().to_string();
        let moved = entry.from.filter(|from| *from != to);
        let moved = moved.map(|from| ModuleEdit::Move {
            from,
            to: to.clone(),
        });
        let module = Module {
            at: to,
            kind: entry.kind,
            nodes: counts(&entry.counts)
                .filter(|_| kind.has_boards)
                .unwrap_or_default(),
            partition: old.and_then(|old| old.partition),
        };
        Ok(moved.into_iter().chain([ModuleEdit::Set(module)]).collect())
    }
}

impl ModulePane {
    /// Whether the change it answers was refused.
    pub fn refused(&self) -> bool {
        let modules = self.modules.iter().any(|row| row.refused);
        modules || self.cables.iter().any(|row| row.refused) || self.problem.is_some()
    }

    /// Say `problem` on the row it is about, or else above them all.
    fn place(&mut self, problem: Problem) {
        let part = &problem.part;
        let cable = self.cables.iter_mut().find(|row| {
            let [a, b] = &row.ends;
            [a, b].contains(&part) || [format!("{a}-{b}"), format!("{b}-{a}")].contains(part)
        });
        let module = part.split('/').next();
        let module = self.modules.iter_mut().find(|row| Some(&*row.at) == module);
        let row = cable.map(|row| (&mut row.detail, &mut row.refused));
        let Some((detail, refused)) = row.or(module.map(|row| (&mut row.detail, &mut row.refused)))
        else {
            let message = describe::join(vec![problem]).to_string();
            self.problem = Some(match self.problem.take() {
                Some(before) => format!("{before}\n{message}"),
                None => message,
            });
            return;
        };
        if std::mem::replace(refused, true) {
            *detail += "\n";
        } else {
            detail.clear();
        }
        *detail += &problem.message;
    }
}

fn row(module: &Module, cables: u32, remembers: bool) -> ModuleRow {
    let counts: Vec<_> = module.nodes.iter().map(u32::to_string).collect();
    ModuleRow {
        at: module.at.clone(),
        kind: module.kind.clone(),
        title: describe_one(module),
        detail: match counts.len() {
            0 | 1 => String::new(),
            boards => format!("{boards} node boards with {} CPUs", counts.join(", ")),
        },
        counts: counts.join(","),
        processors: module.nodes.iter().sum(),
        cables,
        remembers,
        refused: false,
        remove: format!("{} {}", UiString::Remove.text(), module.at),
    }
}

fn cable_row(ends: &[String; 2]) -> CableRow {
    let [one, other] = ends;
    CableRow {
        ends: ends.clone(),
        title: format!("{one} to {other}"),
        detail: String::new(),
        refused: false,
        remove: format!("{} {one}, {other}", UiString::Remove.text()),
    }
}

fn kind(kind: &ModuleType) -> ModuleKind {
    ModuleKind {
        id: kind.name.clone(),
        name: kind.description.clone(),
        has_boards: kind.nodes > 0,
    }
}

impl super::Machine {
    /// What the Modules page shows, or None where the machine's engine cannot
    /// change its modules. Runs the engine's program: off the UI thread.
    pub fn module_pane(&self) -> CoreResult<Option<ModulePane>> {
        Ok(self.modules()?.map(|settings| settings.pane(vec![])))
    }

    /// Make one change and return the page as it then is. One the engine
    /// refuses changes nothing, and the page says why. Off the UI thread.
    pub fn change_modules(&self, action: ModuleAction) -> CoreResult<Option<ModulePane>> {
        let Some(settings) = self.modules()? else {
            return Ok(None);
        };
        if let ModuleAction::Save(entry @ ModuleEntry { from: None, .. }) = &action {
            // The edit itself would change the one that is there.
            let to = entry.at.trim();
            if settings.modules.iter().any(|module| module.at == to) {
                let error = format!("there is a module at {to} already");
                return Ok(Some(settings.pane(vec![Problem::new("module", to, error)])));
            }
        }
        let edits = settings.edits(action)?;
        let change = Change::EditModules(ModuleChange {
            edits,
            ..Default::default()
        });
        match self.edit_modules(&change)? {
            Ok(report) => {
                let mut pane = self.module_pane()?;
                if let Some(pane) = &mut pane {
                    pane.notes = report.lines.iter().filter_map(Line::shown).collect();
                }
                Ok(pane)
            }
            Err(problems) => Ok(Some(settings.pane(problems))),
        }
    }
}
