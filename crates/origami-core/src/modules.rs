//! Changes to a machine's modules, their node boards and the cables between
//! them, and to whatever names a part of a module that is now elsewhere.

use crate::inspect::{open, Loaded};
use crate::Report;
use origami_engine::Engine;
use origami_machine::describe::{self, MachineType, ModuleType, Problem, SerialLine};
use origami_machine::modules::{Cable, Module};
use origami_machine::{settings, vocabulary, Build, Error, MachineFile, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModuleEdit {
    /// Put this module at its location, in place of one of its type there.
    Set(Module),
    Remove(String),
    Move {
        from: String,
        to: String,
    },
    /// Join two ports, each `LOCATION/PORT`.
    Connect([String; 2]),
    Disconnect([String; 2]),
    /// Go back to the cables the machine has when none are listed.
    StandardCables,
}

/// Edits applied together, with PROM images for a new module's files where
/// they cannot be downloaded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleChange {
    pub edits: Vec<ModuleEdit>,
    #[serde(default)]
    pub boot_prom: Option<PathBuf>,
    #[serde(default)]
    pub io_prom: Option<PathBuf>,
}

/// The modules of the machine in `file`, which may leave them to its size.
pub fn modules(file: &MachineFile, build: &Build) -> Vec<Module> {
    match file.machine.modules.is_empty() {
        true => build.modules.clone(),
        false => file.machine.modules.clone(),
    }
}

/// The modules and cables of the machine in `dir`, as its edits spell them.
pub fn module_list(engine: &dyn Engine, dir: &Path) -> Result<Report> {
    let loaded = open(engine, dir)?;
    let build = loaded.build()?;
    let mut report = Report::default();
    for module in modules(&loaded.file, &build) {
        let counts = module.nodes.iter().map(|cpus| format!(":{cpus}"));
        let partition = module.partition.map(|n| format!(",partition={n}"));
        report.detail(format!(
            "module {}={}{}{}",
            module.at,
            module.kind,
            counts.collect::<String>(),
            partition.unwrap_or_default()
        ));
    }
    for Cable { ends: [a, b] } in &build.cables {
        report.detail(format!("cable {a},{b}"));
    }
    if build.modules.is_empty() {
        report.result(format!("{} has no modules to list", build.product));
    }
    Ok(report)
}

/// What a pane that changes a machine's modules shows.
#[derive(Clone, Debug)]
pub struct ModuleSettings {
    pub modules: Vec<Module>,
    pub cables: Vec<Cable>,
    /// Whether they are the ones the machine has when none are listed.
    pub standard_cables: bool,
    /// The types it can have more of, each described as a person calls it.
    pub types: Vec<ModuleType>,
    /// Where there are modules whose firmware keeps something in the machine's folder.
    pub remembering: Vec<String>,
}

impl ModuleSettings {
    /// None for a machine whose modules cannot be changed on its engine.
    pub(crate) fn read(loaded: &Loaded) -> Result<Option<Self>> {
        let (file, build) = (&loaded.file, loaded.build()?);
        let Some(machine) = loaded.machines.machine(&build.product) else {
            return Ok(None);
        };
        if machine.modules.is_empty() {
            return Ok(None);
        }
        let types = machine.modules.iter();
        let types = types.filter_map(|kind| loaded.machines.module(kind));
        let types = types.map(|kind| ModuleType {
            description: vocabulary::get().module_label(&kind.name).into(),
            ..kind.clone()
        });
        let stores = build.stores.iter().filter(|store| !store.read_only);
        Ok(Some(Self {
            remembering: stores.filter_map(|store| store.at.clone()).collect(),
            modules: modules(file, &build),
            cables: build.cables.clone(),
            standard_cables: file.machine.cables.is_empty(),
            types: types.collect(),
        }))
    }

    /// Every port a cable can go in.
    pub fn ports(&self) -> Vec<String> {
        let ports = |module: &Module| {
            let kind = self.types.iter().find(|kind| kind.name == module.kind);
            let ports = kind.map_or(&[][..], |kind| &kind.ports);
            let at = module.at.clone();
            ports
                .iter()
                .map(move |port| format!("{at}/{port}"))
                .collect::<Vec<_>>()
        };
        self.modules.iter().flat_map(ports).collect()
    }
}

/// A machine's modules in words.
pub(crate) fn describe(build: &Build) -> String {
    let modules = build.modules.iter().map(describe_one);
    modules.collect::<Vec<_>>().join(", ")
}

/// `001c04 C-brick (4 CPUs)`.
pub fn describe_one(module: &Module) -> String {
    let name = vocabulary::get().module_label(&module.kind);
    let cpus = module.nodes.iter().sum();
    match module.nodes.is_empty() {
        true => format!("{} {name}", module.at),
        false => {
            let cpus = origami_machine::listing::plural(cpus, "CPU");
            format!("{} {name} ({cpus})", module.at)
        }
    }
}

/// The error `message`, about the module at or the cable in `part`.
fn refuse(code: &str, part: &str, message: String) -> Error {
    describe::join(vec![Problem::new(code, part, message)])
}

fn at(end: &str) -> &str {
    end.split_once('/').map_or(end, |(at, _)| at)
}

fn same_ends(cable: &Cable, ends: &[String; 2]) -> bool {
    let [a, b] = &cable.ends;
    [a, b] == [&ends[0], &ends[1]] || [b, a] == [&ends[0], &ends[1]]
}

/// A machine's modules on their way to being changed.
pub(crate) struct Edited {
    pub modules: Vec<Module>,
    /// None for the standard cabling.
    pub cables: Option<Vec<Cable>>,
    /// The cables the machine has now, for the first change to one.
    standard: Vec<Cable>,
    /// Each module's old and new location.
    pub moved: Vec<(String, String)>,
}

impl Edited {
    pub fn new(file: &MachineFile, build: &Build, machine: &MachineType) -> Result<Self> {
        if machine.modules.is_empty() {
            let product = &build.product;
            return Err(format!("{product} is one box, with no modules to change").into());
        }
        Ok(Self {
            modules: modules(file, build),
            cables: Some(file.machine.cables.clone()).filter(|cables| !cables.is_empty()),
            standard: build.cables.clone(),
            moved: vec![],
        })
    }

    fn find(&self, at: &str) -> Result<usize> {
        let index = self.modules.iter().position(|module| module.at == at);
        let known: Vec<_> = self.modules.iter().map(|m| m.at.as_str()).collect();
        index.ok_or_else(|| {
            let error = format!("there is no module at {at}; it has {}", known.join(", "));
            refuse("module", at, error)
        })
    }

    pub fn apply(&mut self, edit: &ModuleEdit) -> Result<()> {
        match edit {
            ModuleEdit::Set(module) => match self.find(&module.at) {
                Ok(index) if self.modules[index].kind == module.kind => {
                    self.modules[index] = module.clone();
                }
                Ok(index) => {
                    let (at, kind) = (&module.at, &self.modules[index].kind);
                    let error = format!("the {kind} at {at} has to be removed first");
                    return Err(refuse("module", at, error));
                }
                Err(_) => self.insert(module.clone()),
            },
            ModuleEdit::Remove(place) => {
                let index = self.find(place)?;
                self.modules.remove(index);
                let on = |cable: &Cable| cable.ends.iter().any(|end| at(end) == place);
                self.cables
                    .iter_mut()
                    .for_each(|all| all.retain(|c| !on(c)));
                self.moved.retain(|(_, to)| to != place);
            }
            ModuleEdit::Move { from, to } => {
                let index = self.find(from)?;
                if self.find(to).is_ok() {
                    let error = format!("there is a module at {to} already");
                    let hint = "to swap them, move one to a free location first";
                    return Err(refuse("module", to, format!("{error}; {hint}")));
                }
                self.modules[index].at.clone_from(to);
                let cables = self.cables.iter_mut().flatten();
                for end in cables.flat_map(|cable| &mut cable.ends) {
                    if at(end) == from {
                        *end = format!("{to}{}", &end[from.len()..]);
                    }
                }
                match self.moved.iter_mut().find(|(_, now)| now == from) {
                    Some((_, now)) => now.clone_from(to),
                    None => self.moved.push((from.clone(), to.clone())),
                }
            }
            ModuleEdit::Connect(ends) => {
                let ends = ends.clone();
                self.list_cables().push(Cable { ends });
            }
            ModuleEdit::Disconnect(ends) => {
                let cables = self.list_cables();
                let count = cables.len();
                cables.retain(|cable| !same_ends(cable, ends));
                if cables.len() == count {
                    let [a, b] = ends;
                    let error = format!("no cable joins {a} and {b}");
                    return Err(refuse("cable", &format!("{a}-{b}"), error));
                }
            }
            ModuleEdit::StandardCables => self.cables = None,
        }
        Ok(())
    }

    /// Put `module` in location order if it has node boards, so that they get
    /// their numbers back, and else last, so that the disks stay in place.
    fn insert(&mut self, module: Module) {
        let place = |module: &Module| (module.at.len(), module.at.clone());
        let after = |other: &Module| !other.nodes.is_empty() && place(other) > place(&module);
        let boards = |other: &Module| !other.nodes.is_empty();
        let next = self.modules.iter().position(after);
        let last = self.modules.iter().rposition(boards).map(|last| last + 1);
        let index = next.or(last).filter(|_| boards(&module));
        self.modules
            .insert(index.unwrap_or(self.modules.len()), module);
    }

    /// Every cable, to change one.
    fn list_cables(&mut self) -> &mut Vec<Cable> {
        self.cables.get_or_insert_with(|| {
            // A module that is new or elsewhere has standard cables nobody has seen.
            let mut cables = self.standard.clone();
            for end in cables.iter_mut().flat_map(|cable| &mut cable.ends) {
                if let Some((from, to)) = self.moved.iter().find(|(from, _)| from == at(end)) {
                    *end = format!("{to}{}", &end[from.len()..]);
                }
            }
            let known = |end: &String| self.modules.iter().any(|module| module.at == at(end));
            cables.retain(|cable| cable.ends.iter().all(known));
            cables
        })
    }

    /// Write the modules in `file`, unless they are the ones it has.
    pub fn store(self, file: &mut MachineFile, build: &Build) -> Result<()> {
        if self.modules.len() > 1 && self.cables.as_ref().is_some_and(Vec::is_empty) {
            let error = "this would take out every cable, and a machine without any";
            let error = format!("{error} gets the standard ones");
            return Err(refuse("cable", "system", error));
        }
        let cables = self.cables.unwrap_or_default();
        if self.modules != modules(file, build) || cables != file.machine.cables {
            let file = &mut file.machine;
            (file.nodes, file.modules, file.cables) = (vec![], self.modules, cables);
        }
        Ok(())
    }
}

/// How the parts of a machine that has changed are found from their old names.
pub(crate) struct Relocated<'a> {
    pub old: &'a Build,
    pub new: &'a Build,
    pub moved: &'a [(String, String)],
}

impl Relocated<'_> {
    /// Where the module that was at `place` is now.
    fn now<'a>(&'a self, place: &'a str) -> &'a str {
        let moved = self.moved.iter().find(|(from, _)| from == place);
        moved.map_or(place, |(_, to)| to)
    }

    /// The line that was called `name`.
    fn line(&self, name: &str) -> Option<String> {
        let old = |line: &&SerialLine| line.chardev.as_deref() == Some(name);
        let old = self.old.consoles.iter().find(old)?;
        let same = |line: &&SerialLine| {
            line.at.as_deref() == old.at.as_deref().map(|at| self.now(at))
                && line.own_name() == old.own_name()
        };
        self.new.consoles.iter().find(same)?.chardev.clone()
    }

    /// The node board that was called `name`.
    fn board(&self, name: &str) -> Option<String> {
        let place = self.old.board_names().iter().position(|b| b == name)?;
        self.new.board_names().into_iter().nth(self.node(place)?)
    }

    /// The number the node board `place` has now.
    fn node(&self, place: usize) -> Option<usize> {
        let mut left = place;
        let module = self.old.modules.iter().find(|module| {
            let here = left < module.nodes.len();
            left -= if here { 0 } else { module.nodes.len() };
            here
        })?;
        let at = self.now(&module.at);
        let mut before = 0;
        for now in &self.new.modules {
            if now.at == at && left < now.nodes.len() {
                return Some(before + left);
            }
            before += now.nodes.len();
        }
        None
    }

    /// The name of the setting `key` for the part it is about, which may have
    /// another number now; none where that part is gone.
    fn setting(&self, key: &str) -> Result<Option<String>> {
        let (name, slot) = settings::split(key);
        let slots = |build: &Build| {
            build
                .setting(name)
                .and_then(|setting| setting.slots.clone())
        };
        let (Some(slot), Some(old)) = (slot, slots(self.old)) else {
            return Ok(Some(key.into()));
        };
        let label = old.keys.iter().position(|key| key == slot);
        let label = label.and_then(|index| old.labels.get(index));
        // As in `node 1 DIMM 0`.
        let part = label.and_then(|label| label.strip_prefix("node ")?.split_once(' '));
        let part = part.and_then(|(node, part)| Some((node.parse().ok()?, part)));
        let Some((node, part)) = part else {
            let places = |build: &'_ Build| build.modules.iter().map(|m| m.at.clone()).collect();
            let (old, new): (Vec<String>, Vec<String>) = (places(self.old), places(self.new));
            if old == new {
                return Ok(Some(key.into()));
            }
            let error = "is for a part that a change of the modules would give another number";
            let error = format!("the setting {key} {error}; take it out of machine.toml first");
            return Err(refuse("module", "system", error));
        };
        let new = slots(self.new)
            .zip(self.node(node))
            .and_then(|(new, node)| {
                let label = format!("node {node} {part}");
                let index = new.labels.iter().position(|other| *other == label)?;
                new.keys.get(index).cloned()
            });
        Ok(new.map(|slot| format!("{name}.{slot}")))
    }

    /// Give what `file` says about a part the name the part has now, and refuse
    /// what an engine's own numbers would put in another module. Returns the
    /// settings of the parts that are gone.
    pub fn apply(&self, file: &mut MachineFile) -> Result<Vec<String>> {
        let mut gone = vec![];
        for (key, value) in std::mem::take(&mut file.machine.inputs) {
            match self.setting(&key)? {
                Some(key) => _ = file.machine.inputs.insert(key, value),
                None => gone.push(format!("{key}={value}")),
            }
        }
        if let Some(console) = &mut file.machine.console {
            *console = self.line(console).unwrap_or_else(|| console.clone());
        }
        for port in &mut file.port {
            port.name = self.line(&port.name).unwrap_or_else(|| port.name.clone());
        }
        for on in &mut file.peripheral {
            on.line = self.line(&on.line).unwrap_or_else(|| on.line.clone());
        }
        for on in &mut file.number_file {
            on.line = self.line(&on.line).unwrap_or_else(|| on.line.clone());
        }
        for part in &mut file.part {
            if let Some((kind @ ("processor" | "memory"), name)) = part.at.split_once('/') {
                if let Some(name) = self.board(name) {
                    part.at = format!("{kind}/{name}");
                }
            } else if let Some((kind, name)) = part.at.split_once('/') {
                if let Some(Ok(name)) = self.slot(name) {
                    part.at = format!("{kind}/{name}");
                }
            }
        }
        let same = |old: Option<&Option<String>>, new: Option<&Option<String>>| {
            let old = old.and_then(|at| at.as_deref()).map(|at| self.now(at));
            old.is_none() || old == new.and_then(|at| at.as_deref())
        };
        let elsewhere = |what: String, at: &str| {
            let error = "and would not stay there; take it out first";
            refuse(
                "module",
                at,
                format!("{what} is in the module at {at} {error}"),
            )
        };
        for drive in &file.drive {
            let bus = |build: &'_ Build| build.scsi_bus(drive.bus).map(|bus| bus.at.clone());
            let (old, new) = (bus(self.old), bus(self.new));
            if !same(old.as_ref(), new.as_ref()) {
                let what = format!("the drive {}", drive.name);
                return Err(elsewhere(
                    what,
                    old.flatten().as_deref().unwrap_or_default(),
                ));
            }
        }
        for pipe in &mut file.pipe {
            match self.slot(&pipe.slot) {
                Some(Ok(name)) => pipe.slot = name,
                Some(Err(at)) => {
                    let what = format!("the {} in {}", pipe.product, pipe.slot);
                    return Err(elsewhere(what, &at));
                }
                None => (),
            }
        }
        for board in &mut file.board {
            match self.slot(&board.slot) {
                Some(Ok(name)) => board.slot = name,
                Some(Err(at)) => {
                    let what = format!("the board in {}", board.slot);
                    return Err(elsewhere(what, &at));
                }
                None => (),
            }
        }
        Ok(gone)
    }

    /// What the slot that was called `name` is called now, or the module it
    /// was in where that has no such slot; none for a slot in no module.
    fn slot(&self, name: &str) -> Option<std::result::Result<String, String>> {
        let old = self.old.slots().find(|slot| slot.name == name)?;
        let at = self.now(old.at?);
        let mut new = self.new.slots().filter(|slot| slot.at == Some(at));
        let same = new.find(|slot| slot.own() == old.own());
        Some(match same {
            Some(slot) => Ok(slot.name.into()),
            None => Err(at.into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbered_modules_stay_in_number_order() {
        let mut machine = Edited {
            modules: vec![],
            cables: None,
            standard: vec![],
            moved: vec![],
        };
        for at in ["1", "10", "2", "9"] {
            let (at, kind) = (at.into(), "origin2000".into());
            let (nodes, partition) = (vec![2, 2], None);
            let module = Module {
                at,
                kind,
                nodes,
                partition,
            };
            machine.apply(&ModuleEdit::Set(module)).unwrap();
        }
        let places: Vec<_> = machine.modules.iter().map(|m| m.at.as_str()).collect();
        assert_eq!(places, ["1", "2", "9", "10"]);
    }

    /// An Origin 2000 of the modules at `places`, as QEMU describes it.
    fn rack(places: &[&str]) -> Build {
        let modules = places.iter();
        let modules = modules.map(|at| json!({"at": at, "type": "origin2000", "nodes": [2]}));
        let slot = |(index, at): (usize, &&str)| match places {
            [_] => json!({"name": "io5", "at": at}),
            _ => json!({"name": format!("m{index}-io5"), "at": at}),
        };
        // One slot is in whichever module is listed first.
        let first = json!({"name": "pci1", "at": places[0]});
        // And one belongs to the machine, with its store.
        let shared = json!({"name": "pci2"});
        let store = json!({"name": "pci2-flash", "size": 16, "initial": "erased"});
        let pipe = |(index, at): (usize, &&str)| {
            let mut slot = slot((index, at));
            slot["name"] = slot["name"].as_str().unwrap().replace("io5", "io3").into();
            slot["description"] = "".into();
            slot["placement"] = json!([]);
            slot["changeable"] = false.into();
            slot["families"] = json!([]);
            slot
        };
        let line = |(index, at): (usize, &&str)| {
            let name = match index {
                0 => "elsc".to_string(),
                _ => format!("elsc-node{index}"),
            };
            json!({"kind": "console", "node": index, "chardev": name, "serial": index, "at": at})
        };
        let processor = json!({
            "id": "r10000", "default": true, "cpu-type": "r10000", "cpus-per-node": [2],
            "clock-hz": 195000000, "cache-mib": 4,
            "memory": {"accepted-mib": [256], "default-mib": 256},
        });
        let reply = json!({
            "machines": [{
                "name": "origin2000-rack", "description": "", "processors": [processor],
                "sizes": [], "modules": ["origin2000"], "max-modules": 8,
                "usb-input": false, "hostid-source": "",
            }],
            "configurations": [{
                "machine": "origin2000-rack", "listed": true, "processor": "r10000",
                "population": vec![2; places.len()],
                "modules": modules.collect::<Vec<_>>(),
                "serial-lines": places.iter().enumerate().map(line).collect::<Vec<_>>(),
                "board-slots": places.iter().enumerate().map(slot).chain([first, shared]).collect::<Vec<_>>(),
                "stores": [store],
                "graphics": {
                    "max-pipes": 1, "headless": true,
                    "slots": places.iter().enumerate().map(pipe).collect::<Vec<_>>(),
                },
            }],
        });
        let machines = origami_machine::Description::read("qemu", reply).unwrap();
        machines.builds[0].clone()
    }

    #[test]
    fn a_board_stays_in_its_module() {
        let mut file = MachineFile::parse(
            r#"
            format = 6
            product = "origin2000-rack"
            processors = 2
            processor = "r10000"
            memory_per_node = "256MiB"
            [[graphics]]
            slot = "2/io3"
            family = "mgras"
            board = "si"
            [[board]]
            slot = "2/io5"
            board = "030-1457"
            [[peripheral]]
            line = "2/elsc"
            devices = ["wacom"]
            [firmware.boot-prom]
            kind = "ip27-prom"
            sha256 = "00"
            "#,
        )
        .unwrap();
        let mut change = |from: &[&str], to: &[&str], moved: &[(String, String)]| {
            let (old, new) = (rack(from), rack(to));
            let (old, new) = (&old, &new);
            Relocated { old, new, moved }.apply(&mut file)?;
            let slots = [&file.board[0].slot, &file.pipe[0].slot];
            Result::Ok(slots.map(|slot| format!("{slot} {}", new.engine_slot(slot))))
        };
        let lines = rack(&["1", "2"]).consoles;
        assert_eq!(lines[1].chardev.as_deref(), Some("2/elsc"));
        let after = change(&["1", "2"], &["2"], &[]).unwrap();
        assert_eq!(after, ["2/io5 io5", "2/io3 io3"]);
        let after = change(&["2"], &["1", "2", "3"], &[]).unwrap();
        assert_eq!(after, ["2/io5 m1-io5", "2/io3 m1-io3"]);
        let moved = [("2".to_string(), "4".to_string())];
        let after = change(&["1", "2", "3"], &["1", "3", "4"], &moved).unwrap();
        assert_eq!(after, ["4/io5 m2-io5", "4/io3 m2-io3"]);
        let error = change(&["1", "3", "4"], &["1", "3"], &[]).unwrap_err();
        assert!(error.to_string().contains("in the module at 4"), "{error}");
        assert_eq!(file.peripheral[0].line, "4/elsc");

        file.board[0].slot = "4/pci1".into();
        let (old, new) = (&rack(&["4"]), &rack(&["1", "4"]));
        let error = Relocated {
            old,
            new,
            moved: &[],
        }
        .apply(&mut file)
        .unwrap_err();
        assert!(error.to_string().contains("in the module at 4"), "{error}");
    }

    /// Whichever module is first, and where only one is left.
    #[test]
    fn a_part_of_no_module_keeps_its_name_and_its_file() {
        let mut file = MachineFile::parse(
            "format = 6\nproduct = \"origin2000-rack\"\nprocessors = 2\n\
             memory_per_node = \"256MiB\"\n[[board]]\nslot = \"pci2\"\nboard = \"030-1457\"\n",
        )
        .unwrap();
        let moved = [("2".to_string(), "4".to_string())];
        for (from, to) in [
            (&["2"][..], &["2", "1"][..]),
            (&["2", "1"], &["1"]),
            (&["1", "2"], &["4", "1"]),
        ] {
            let (old, new) = (&rack(from), &rack(to));
            let moved = &moved[..];
            Relocated { old, new, moved }.apply(&mut file).unwrap();
            assert_eq!(file.board[0].slot, "pci2");
            for build in [old, new] {
                assert_eq!(build.stores[0].listed_file(), "pci2-flash.raw");
            }
        }
    }
}
