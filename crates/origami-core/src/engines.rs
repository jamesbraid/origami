//! Which engines can run a machine, and moving a machine from one to another.

use crate::Report;
use origami_engine::{DiskFormat, DriveKind, Engine, EngineStores};
use origami_machine::describe::{Difference, Problem};
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine;
use origami_machine::{control, disk_format, missing_image, read_machine, stores};
use origami_machine::{write_machine, Build, Description, MachineFile, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What one engine makes of a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineOption {
    pub engine: String,
    /// Why it cannot run the machine; empty when it can.
    pub problems: Vec<Problem>,
    /// What it leaves out or replaces when it does.
    pub differences: Vec<Difference>,
    /// Whether the machine runs on it now.
    pub remembered: bool,
}

impl EngineOption {
    /// The parts to accept stand-ins for before it can run the machine; none
    /// where it needs no stand-in or where one would not be enough.
    pub fn stand_ins_needed(&self) -> Vec<String> {
        if self.problems.iter().any(|p| p.code != Problem::STAND_IN) {
            return vec![];
        }
        let mut parts: Vec<_> = self.problems.iter().map(|p| p.part.clone()).collect();
        parts.dedup();
        parts
    }
}

/// What each of `engines` makes of the stopped machine in `dir`, taking its
/// own part for each one `stand_ins` names. Reads the machine, never writes it.
pub fn engine_options(
    engines: &[&dyn Engine],
    dir: &Path,
    stand_ins: &[String],
) -> Result<Vec<EngineOption>> {
    let view = View::read(engines, dir, stand_ins)?;
    Ok(engines.iter().map(|engine| view.option(*engine)).collect())
}

/// The machine, as every engine is asked about it.
struct View<'a> {
    engines: &'a [&'a dyn Engine],
    dir: MachineDir,
    file: MachineFile,
    stand_ins: &'a [String],
}

impl<'a> View<'a> {
    fn read(engines: &'a [&'a dyn Engine], dir: &Path, stand_ins: &'a [String]) -> Result<Self> {
        let file = read_machine(dir)?;
        for name in stand_ins {
            let recorded = |part: &&origami_machine::Part| part.at == *name;
            let part = file.part.iter().find(recorded);
            if !part.is_some_and(|p| p.part_number.is_some() || p.revision.is_some()) {
                return Err(format!(
                    "the machine records no part number or revision for {name}, so it needs no \
                     stand-in"
                )
                .into());
            }
        }
        Ok(Self {
            engines,
            dir: MachineDir::new(dir),
            file,
            stand_ins,
        })
    }

    /// The engine the machine is on, if this Origami has it.
    fn current(&self) -> Option<&'a dyn Engine> {
        let id = &self.file.engine.id;
        self.engines.iter().copied().find(|e| e.info().id == *id)
    }

    fn option(&self, engine: &dyn Engine) -> EngineOption {
        let id = engine.info().id;
        let mut option = EngineOption {
            remembered: self.file.engine.id == id,
            engine: id,
            problems: vec![],
            differences: vec![],
        };
        let machines = match engine.describe() {
            Ok(machines) => machines,
            Err(error) => {
                option.problems = vec![Problem::new("engine", "system", error)];
                return option;
            }
        };
        option.problems = machines.check(&self.file);
        let Ok(build) = machines.build(&self.file.machine) else {
            return option;
        };
        let (problems, differences) = machines.check_parts(&build, &self.file, self.stand_ins);
        option.problems.extend(problems);
        option.differences = differences;
        self.check_drives(engine, &mut option);
        self.check_stores(&machines, &build, &mut option);
        self.check_rules(engine, &machines, &build, &mut option);
        option
    }

    fn check_drives(&self, engine: &dyn Engine, option: &mut EngineOption) {
        let id = &option.engine;
        let known = engine.info().capabilities.disk_formats;
        for drive in &self.file.drive {
            let formats = known.iter().find(|f| kind_name(f.kind) == drive.kind);
            let image = self.dir.resolve(&drive.image);
            let format = disk_format(&image);
            // Only a move to another engine can leave writes behind.
            let others = self.engines.iter().filter(|_| !option.remembered);
            let held_by = others
                .map(|other| (other.info().id, other))
                .find(|(other, engine)| other != id && engine.holds_writes(&self.dir, drive));
            let name = &drive.name;
            let message = match (formats, held_by) {
                (None, _) => format!("{id} has no {} drive for {name}", drive.kind),
                (Some(_), _) if drive.image.is_empty() => missing_image(drive),
                (Some(_), _) if !image.is_file() => {
                    format!("missing drive image {} of {name}", drive.image)
                }
                (Some(known), _) if !reads(&known.formats, format) => format!(
                    "{id} cannot read the {format} image of {name} as a {}",
                    drive.kind
                ),
                (_, Some((other, _))) => format!(
                    "{other} holds what the guest wrote to {name} outside its image, where {id} \
                     would not see it"
                ),
                _ => continue,
            };
            let part = format!("drive/{name}");
            option.problems.push(Problem::new("drive", &part, message));
        }
    }

    fn check_stores(&self, machines: &Description, build: &Build, option: &mut EngineOption) {
        for store in &build.stores {
            let path = stores::state_path(self.dir.path(), store);
            let Ok(found) = path.metadata() else { continue };
            if found.len() != store.size {
                let message = format!(
                    "{} is {} bytes, and {} needs {}",
                    path.display(),
                    found.len(),
                    option.engine,
                    store.size
                );
                let part = format!("store/{}", store.name);
                option.problems.push(Problem::new("state", &part, message));
            }
        }
        if option.remembered {
            return;
        }
        let current = self.current().and_then(|engine| {
            let theirs = engine.describe().ok()?;
            let build = theirs.build(&self.file.machine).ok()?;
            Some((theirs, build))
        });
        let missing = stores::missing(self.dir.path(), build);
        for store in &missing {
            let part = format!("store/{}", store.name);
            let had = |(_, theirs): &(Arc<Description>, Build)| {
                theirs.stores.iter().any(|s| s.name == store.name)
            };
            if current.as_ref().is_some_and(had) {
                let path = stores::state_path(self.dir.path(), store);
                let message = format!("missing machine state {}", path.display());
                option.problems.push(Problem::new("state", &part, message));
            } else {
                let message = format!("{} starts with a new {}", option.engine, store.name);
                option.differences.push(Difference::new(&part, message));
            }
        }
        let Some((theirs, their_build)) = current else {
            return;
        };
        let from = &self.file.engine.id;
        let own = |machines: &Description, build: &Build| {
            let topology = machines.topology(&build.topology);
            topology.is_some_and(|topology| topology.own_state)
        };
        if own(machines, build) || own(&theirs, &their_build) {
            let message = format!(
                "{from} and {} keep this machine's NVRAM and flash in ways the other does not read",
                option.engine
            );
            option
                .problems
                .push(Problem::new("state", "system", message));
        }
        if self.file.machine.processor.is_none() && build.processor != their_build.processor {
            let message = format!(
                "{} fits a {}, not the {} the machine has under {from}",
                option.engine, build.processor, their_build.processor
            );
            option
                .differences
                .push(Difference::new("processor", message));
        }
    }

    /// The engine's own rules, asked only about a machine it could build.
    fn check_rules(
        &self,
        engine: &dyn Engine,
        machines: &Description,
        build: &Build,
        option: &mut EngineOption,
    ) {
        if !option.problems.is_empty() {
            return;
        }
        let refused = |error: String| Problem::new("engine", "system", error);
        let model = match self.model(machines, &option.engine) {
            Ok(model) => model,
            Err(error) => return option.problems.push(refused(error.to_string())),
        };
        option.problems = engine.problems(&model, build);
        if let Err(error) = engine.check_options(&model) {
            option.problems.push(refused(error.to_string()));
        }
        // The rest needs every store in place.
        if option.problems.is_empty() && stores::missing(self.dir.path(), build).is_empty() {
            let report = engine.validate(&model, &self.dir);
            let errors = report.errors().map(|p| refused(p.message.clone()));
            option.problems.extend(errors);
        }
    }

    /// The machine as it would be on the engine `id`.
    fn model(&self, machines: &Description, id: &str) -> Result<Machine> {
        let mut file = self.file.clone();
        file.engine.switch(id);
        Machine::from_file(machines, &file)
    }

    /// The engine to run the machine on: the one `wanted` names, else the
    /// one it is on, else the first that can.
    fn choose(&self, wanted: Option<&str>) -> Result<(usize, Vec<Difference>)> {
        let ids: Vec<_> = self.engines.iter().map(|engine| engine.info().id).collect();
        let index = |id: &str| ids.iter().position(|known| known == id);
        let (chosen, option) = match (wanted, index(&self.file.engine.id)) {
            (Some(wanted), _) => {
                let chosen = index(wanted).ok_or_else(|| {
                    format!(
                        "this Origami has no engine {wanted}; it has {}",
                        ids.join(", ")
                    )
                })?;
                (chosen, self.option(self.engines[chosen]))
            }
            // Opening the machine reports anything else.
            (None, Some(chosen)) => {
                let machines = self.engines[chosen].describe()?;
                let build = machines.build(&self.file.machine)?;
                let (problems, differences) =
                    machines.check_parts(&build, &self.file, self.stand_ins);
                let option = EngineOption {
                    engine: ids[chosen].clone(),
                    problems,
                    differences,
                    remembered: true,
                };
                (chosen, option)
            }
            (None, None) => {
                let options = self.engines.iter().map(|engine| self.option(*engine));
                let options: Vec<_> = options.collect();
                let able = options.iter().position(|o| o.problems.is_empty());
                let Some(chosen) = able else {
                    let refusals: Vec<_> = options.iter().map(refusal).collect();
                    return Err(refusals.join("\n").into());
                };
                (chosen, options.into_iter().nth(chosen).unwrap())
            }
        };
        if option.problems.is_empty() {
            return Ok((chosen, option.differences));
        }
        let mut message = refusal(&option);
        let others = self.engines.iter().enumerate();
        let able = others
            .filter(|(index, _)| *index != chosen)
            .map(|(_, engine)| self.option(*engine))
            .find(|option| option.problems.is_empty());
        if let Some(able) = able {
            message.push_str(&format!("\n{} can run it", able.engine));
        }
        Err(message.into())
    }
}

fn refusal(option: &EngineOption) -> String {
    let reasons: Vec<_> = option.problems.iter().map(|p| p.message.as_str()).collect();
    format!("{} cannot run it: {}", option.engine, reasons.join("; "))
}

fn kind_name(kind: DriveKind) -> &'static str {
    match kind {
        DriveKind::Disk => "disk",
        DriveKind::Cdrom => "cdrom",
        DriveKind::Tape => "tape",
    }
}

fn reads(formats: &[DiskFormat], format: &str) -> bool {
    formats.iter().any(|known| known.extension() == format)
}

/// What `origami info` says of the engines.
pub fn engine_report(options: &[EngineOption]) -> Report {
    let mut report = Report::default();
    for option in options {
        report.detail(match (option.remembered, option.problems.is_empty()) {
            (_, false) => refusal(option),
            (true, true) => format!("runs on {}", option.engine),
            (false, true) => format!("{} can run it", option.engine),
        });
        for difference in &option.differences {
            report.detail(format!("  {}", difference.message));
        }
    }
    report
}

/// A machine put on an engine. Dropping it puts the machine back on the
/// engine it was on, as a failed start wants, unless [`keep`](Self::keep) says
/// it runs. Stores made for the new engine stay.
#[derive(Debug)]
pub struct Chosen {
    /// The engine's place in the list given.
    pub engine: usize,
    pub differences: Vec<Difference>,
    /// The machine and the engine it was on, where this changed it.
    before: Option<(PathBuf, String)>,
}

impl Chosen {
    pub fn keep(&mut self) {
        self.before = None;
    }
}

impl Drop for Chosen {
    fn drop(&mut self) {
        let Some((dir, before)) = self.before.take() else {
            return;
        };
        let undone = control::lock_for_edit(&dir, "changing its engine").and_then(|_lock| {
            let mut file = read_machine(&dir)?;
            file.engine.switch(&before);
            write_machine(&dir, &file)
        });
        if let Err(error) = undone {
            eprintln!("warning: could not put the machine back on {before}: {error}");
        }
    }
}

/// Which of `engines` to run the machine in `dir` on, without changing it:
/// see [`put_on_engine`].
pub fn choose_engine(
    engines: &[&dyn Engine],
    dir: &Path,
    wanted: Option<&str>,
    stand_ins: &[String],
) -> Result<Chosen> {
    let (engine, differences) = View::read(engines, dir, stand_ins)?.choose(wanted)?;
    Ok(Chosen {
        engine,
        differences,
        before: None,
    })
}

/// Put the stopped machine in `dir` on the engine `wanted` names, or on the
/// one it is on already, or on the first that can run it. Creates the stores
/// that engine needs and the machine has never had. An engine that cannot run
/// it is an error that says why and names one that can.
pub fn put_on_engine(
    engines: &[&dyn Engine],
    dir: &Path,
    wanted: Option<&str>,
    stand_ins: &[String],
) -> Result<Chosen> {
    let mut chosen = choose_engine(engines, dir, wanted, stand_ins)?;
    let engine = engines[chosen.engine];
    let id = engine.info().id;
    if read_machine(dir)?.engine.id == id {
        return Ok(chosen);
    }
    let _lock = control::lock_for_edit(dir, "changing its engine")?;
    let mut file = read_machine(dir)?;
    let machines = engine.describe()?;
    let build = machines.build(&file.machine)?;
    let missing = stores::missing(dir, &build);
    let engine_stores = EngineStores(engine);
    stores::add(
        &engine_stores,
        dir,
        &build,
        &missing,
        "state.engine",
        (None, None),
    )?;
    let before = file.engine.id.clone();
    file.engine.switch(&id);
    let checked = crate::check(engine, dir, &file).and_then(|_| write_machine(dir, &file));
    if let Err(error) = checked {
        for store in missing {
            let _ = std::fs::remove_file(stores::state_path(dir, store));
        }
        return Err(error);
    }
    chosen.before = Some((dir.to_path_buf(), before));
    Ok(chosen)
}
