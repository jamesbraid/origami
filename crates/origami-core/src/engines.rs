//! Which engines can run a machine, and moving a machine from one to another.

use origami_engine::{DiskFormat, DriveKind, Engine, EngineStores};
use origami_machine::describe::{engine_name, part_name, Difference, Problem};
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine;
use origami_machine::{
    control, disk_format, missing_image, read_machine, settings, stores, vocabulary,
};
use origami_machine::{write_machine, Build, Description, Drive, MachineFile, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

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
    /// The processors that both it and the machine's engine have and that can
    /// go in place of the machine's own, which it lacks.
    pub shared_processors: Vec<String>,
    /// On the machine's own engine, the drives whose guest writes it does not
    /// see and a fold would bring to it.
    pub unseen: Vec<String>,
}

impl EngineOption {
    pub fn can_run(&self) -> bool {
        self.problems.is_empty()
    }

    /// Whether a person may pick it: the machine is on it or can move to it.
    pub fn selectable(&self) -> bool {
        self.can_run() || self.remembered
    }

    /// What to say of it: why it cannot run the machine, else what it leaves out.
    pub fn notes(&self) -> Vec<String> {
        let problems = self.problems.iter().map(|p| p.message.clone());
        let differences = self.differences.iter().map(|d| d.message.clone());
        match self.can_run() {
            true => differences.collect(),
            false => problems.collect(),
        }
    }

    fn name(&self) -> String {
        engine_name(&self.engine)
    }

    /// Whether it runs the machine, in one line.
    pub fn verdict(&self) -> String {
        let name = self.name();
        match (self.remembered, self.can_run()) {
            (_, false) => format!("{name} cannot run it: {}", self.notes().join("; ")),
            (true, true) => format!("runs on {name}"),
            (false, true) => format!("{name} can run it"),
        }
    }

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

    /// The drives to fold before it runs the machine with all the guest wrote;
    /// none where that is not needed or not enough.
    pub fn drives_to_fold(&self) -> Vec<String> {
        if self.can_run() {
            return self.unseen.clone();
        }
        let name = |p: &Problem| {
            let drive = p.part.strip_prefix("drive/")?;
            (p.code == Problem::UNFOLDED).then(|| drive.to_string())
        };
        let drives: Option<_> = self.problems.iter().map(name).collect();
        drives.unwrap_or_default()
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
    /// What the engine it is on builds, or why that is not known. None for a
    /// machine that is on no engine yet.
    current: std::result::Result<Option<Arc<Description>>, String>,
    stand_ins: &'a [String],
}

/// Guest writes to a drive that the engine asked about does not see.
struct HeldElsewhere {
    message: String,
    can_fold: bool,
}

impl HeldElsewhere {
    fn code(&self) -> &'static str {
        match self.can_fold {
            true => Problem::UNFOLDED,
            false => "drive",
        }
    }

    fn difference(&self, drive: &Drive) -> Difference {
        Difference::new(&format!("drive/{}", drive.name), &self.message)
    }
}

impl<'a> View<'a> {
    fn read(engines: &'a [&'a dyn Engine], dir: &Path, stand_ins: &'a [String]) -> Result<Self> {
        let mut file = read_machine(dir)?;
        for name in stand_ins {
            let recorded = |part: &&origami_machine::Part| part.at == *name;
            let part = file.part.iter().find(recorded);
            if !part.is_some_and(|p| p.part_number.is_some() || p.revision.is_some()) {
                return Err(format!(
                    "the machine records no part number or revision for {}, so it needs no \
                     stand-in",
                    part_name(name)
                )
                .into());
            }
        }
        let id = &file.engine.id;
        let engine = engines.iter().find(|e| e.info().id == *id);
        let current = match engine {
            _ if id.is_empty() => Ok(None),
            Some(engine) => engine
                .describe()
                .map(Some)
                .map_err(|error| error.to_string()),
            None => Err("this Origami does not have it".into()),
        };
        // What an earlier file leaves to its engine is the same on another.
        if let Ok(Some(machines)) = &current {
            if let Ok(build) = machines.build(&file.machine) {
                file.record_processor(&build);
            }
        }
        Ok(Self {
            engines,
            dir: MachineDir::new(dir),
            file,
            current,
            stand_ins,
        })
    }

    fn option(&self, engine: &dyn Engine) -> EngineOption {
        let id = engine.info().id;
        let mut option = EngineOption {
            remembered: self.file.engine.id == id,
            engine: id,
            problems: vec![],
            differences: vec![],
            shared_processors: vec![],
            unseen: vec![],
        };
        let machines = match engine.describe() {
            Ok(machines) => machines,
            Err(error) => {
                option.problems = vec![Problem::new("engine", "system", error)];
                return option;
            }
        };
        let build = machines.build(&self.file.machine);
        let left = build.as_ref().map(|build| self.left(&option.engine, build));
        let left = left.unwrap_or_default();
        let mut file = self.file.clone();
        file.switch_engine(&option.engine, &left);
        option.problems = machines.check(&file);
        if !option.remembered {
            self.name_shared_processors(&machines, &mut option);
            option.problems.extend(self.unknown_engine());
        }
        let Ok(build) = build else {
            return option;
        };
        let (problems, differences) = machines.check_parts(&build, &self.file, self.stand_ins);
        option.problems.extend(problems);
        option.differences = differences;
        for name in &left {
            let value = &self.file.machine.inputs[name];
            let message = format!("{} leaves out the setting {name}={value}", option.name());
            option.differences.push(Difference::new("system", message));
        }
        self.check_drives(engine, &mut option);
        if option.remembered {
            for (drive, held) in self.unseen_writes(engine) {
                if held.can_fold {
                    option.unseen.push(drive.name.clone());
                }
                option.differences.push(held.difference(drive));
            }
        }
        self.check_stores(&build, &mut option);
        self.check_rules(engine, &file, &machines, &build, &mut option);
        option
    }

    /// The settings that only the engine the machine is on takes, and `build`
    /// of the engine `id` does not.
    fn left(&self, id: &str, build: &Build) -> Vec<String> {
        let current = self.current.as_ref().ok().and_then(Option::as_ref);
        let theirs = current.and_then(|theirs| theirs.build(&self.file.machine).ok());
        let Some(theirs) = theirs.filter(|_| self.file.engine.id != id) else {
            return vec![];
        };
        let takes = |build: &Build, key: &str| build.setting(settings::split(key).0).is_some();
        let inputs = self.file.machine.inputs.keys();
        let left = inputs.filter(|key| takes(&theirs, key) && !takes(build, key));
        left.cloned().collect()
    }

    /// Say which processors both engines have, where this one lacks the machine's.
    fn name_shared_processors(&self, machines: &Description, option: &mut EngineOption) {
        let Some(problem) = option.problems.iter_mut().find(|p| p.code == "processor") else {
            return;
        };
        let name = &self.file.machine.product;
        let current = self.current.as_ref().ok().and_then(Option::as_ref);
        let theirs = current.and_then(|theirs| theirs.machine(name));
        let (Some(theirs), Some(ours)) = (theirs, machines.machine(name)) else {
            return;
        };
        let ids = theirs.processors.iter();
        let ids = ids.map(|p| vocabulary::get().processor_id(&p.id, name));
        let shared: Vec<_> = ids
            .filter(|id| {
                let same = |p: &origami_machine::describe::ProcessorOption| {
                    vocabulary::get().processor_id(&p.id, name) == *id
                };
                ours.processors.iter().any(same)
            })
            .collect();
        if !shared.is_empty() {
            problem.message.push_str(&format!(
                "; {} and {} both have {}",
                engine_name(&self.file.engine.id),
                engine_name(&option.engine),
                shared.join(", ")
            ));
            if vocabulary::get().replaceable_processor(name) {
                option.shared_processors = shared.into_iter().map(str::to_string).collect();
            }
        }
    }

    /// Why no other engine may take the machine: what its own one keeps for it
    /// cannot be told.
    fn unknown_engine(&self) -> Option<Problem> {
        let from = engine_name(&self.file.engine.id);
        let message = match &self.current {
            Err(error) => format!(
                "the machine last ran on {from}, which may hold disk changes or NVRAM no other \
                 engine reads: {error}"
            ),
            Ok(Some(_)) if self.file.machine.processor.is_none() => {
                format!("the machine names no processor, and {from} cannot say which it has")
            }
            Ok(_) => return None,
        };
        Some(Problem::new("engine", "system", message))
    }

    fn check_drives(&self, engine: &dyn Engine, option: &mut EngineOption) {
        let id = option.name();
        let known = engine.info().capabilities.disk_formats;
        for drive in &self.file.drive {
            let formats = known.iter().find(|f| kind_name(f.kind) == drive.kind);
            let image = self.dir.resolve(&drive.image);
            let format = disk_format(&image);
            let held_by = self.held_by_another(&option.engine, drive, false);
            let name = &drive.name;
            let mut code = "drive";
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
                // Refused only on a move, which would leave the writes behind.
                (_, Some(held)) if !option.remembered => {
                    code = held.code();
                    held.message
                }
                _ => continue,
            };
            let part = format!("drive/{name}");
            option.problems.push(Problem::new(code, &part, message));
        }
    }

    /// What other than the engine `id` holds guest writes to `drive`, in words.
    /// `external` is for an iris of the user's own, which is none of the engines.
    fn held_by_another(&self, id: &str, drive: &Drive, external: bool) -> Option<HeldElsewhere> {
        let name = engine_name(id);
        let others = self.engines.iter().filter(|other| other.info().id != id);
        let mut held = others.map(|other| {
            let writes = other.guest_writes(&self.dir, drive);
            (engine_name(&other.info().id), writes)
        });
        let theirs = || {
            // No iris puts them over a disk without an overlay.
            let used = drive.overlay && !external;
            let built_in = self.engines.iter().any(|engine| engine.info().id == "iris");
            let writes = used.then(|| self.dir.external_iris_writes(drive, built_in))?;
            Some(("An iris of your own (--iris)".into(), writes))
        };
        let (other, writes) = held
            .find(|(_, writes)| !writes.is_empty())
            .or_else(|| theirs().filter(|(_, writes)| !writes.is_empty()))?;
        let mut message = format!(
            "{other} holds what the guest wrote to {} outside its image, where {name} would not \
             see it",
            crate::facade::drive_title(&self.file, drive)
        );
        let can_fold = writes.iter().all(|at| crate::fold::can_fold(at));
        if !can_fold {
            message.push_str("; Origami cannot copy it on this system");
        }
        Some(HeldElsewhere { message, can_fold })
    }

    /// What the engine the machine is on does not see of its disks, left by a
    /// start on another. One that has writes of its own is where the guest is.
    fn unseen_writes(&self, engine: &dyn Engine) -> Vec<(&Drive, HeldElsewhere)> {
        let mine = |drive: &&Drive| engine.guest_writes(&self.dir, drive).is_empty();
        let drives = self.file.drive.iter().filter(mine);
        drives
            .filter_map(|drive| {
                let held = self.held_by_another(&engine.info().id, drive, false)?;
                Some((drive, held))
            })
            .collect()
    }

    fn check_stores(&self, build: &Build, option: &mut EngineOption) {
        for store in &build.stores {
            let path = stores::state_path(self.dir.path(), store);
            let Ok(found) = path.metadata() else { continue };
            if found.len() != store.size {
                let message = format!(
                    "{} is {} bytes, and {} needs {}",
                    path.display(),
                    found.len(),
                    option.name(),
                    store.size
                );
                let part = format!("store/{}", store.name);
                option.problems.push(Problem::new("state", &part, message));
            }
        }
        if option.remembered {
            return;
        }
        let current = self.current.as_ref().ok().and_then(|theirs| {
            let theirs = theirs.as_ref()?;
            Some((theirs, theirs.build(&self.file.machine).ok()?))
        });
        let missing = stores::missing(self.dir.path(), build);
        for store in &missing {
            let part = format!("store/{}", store.name);
            if let Err(error) = stores::under_other_name(self.dir.path(), store) {
                option.problems.push(Problem::new("state", &part, error));
                continue;
            }
            let had = |(_, theirs): &(&Arc<Description>, Build)| {
                theirs.stores.iter().any(|s| s.name == store.name)
            };
            if current.as_ref().is_some_and(had) {
                let path = stores::state_path(self.dir.path(), store);
                let message = format!("missing machine state {}", path.display());
                option.problems.push(Problem::new("state", &part, message));
            } else {
                let message = format!("{} starts with a new {}", option.name(), store.name);
                option.differences.push(Difference::new(&part, message));
            }
        }
    }

    /// The engine's own rules, asked only about a machine it could build.
    fn check_rules(
        &self,
        engine: &dyn Engine,
        file: &MachineFile,
        machines: &Description,
        build: &Build,
        option: &mut EngineOption,
    ) {
        if !option.problems.is_empty() {
            return;
        }
        let refused = |error: String| Problem::new("engine", "system", error);
        let model = match Machine::from_file(machines, file) {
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
                let (problems, mut differences) =
                    machines.check_parts(&build, &self.file, self.stand_ins);
                let unseen = self.unseen_writes(self.engines[chosen]);
                differences.extend(unseen.iter().map(|(drive, held)| held.difference(drive)));
                let option = EngineOption {
                    engine: ids[chosen].clone(),
                    problems,
                    differences,
                    remembered: true,
                    shared_processors: vec![],
                    unseen: vec![],
                };
                (chosen, option)
            }
            (None, None) => {
                if let Some(problem) = self.unknown_engine() {
                    return Err(problem.message.into());
                }
                let options = self.engines.iter().map(|engine| self.option(*engine));
                let options: Vec<_> = options.collect();
                let Some(chosen) = options.iter().position(EngineOption::can_run) else {
                    let able = None;
                    return Err(Box::new(Refused { options, able }));
                };
                (chosen, options.into_iter().nth(chosen).unwrap())
            }
        };
        if option.problems.is_empty() {
            return Ok((chosen, option.differences));
        }
        let others = self.engines.iter().enumerate();
        let able = others
            .filter(|(index, _)| *index != chosen)
            .map(|(_, engine)| self.option(*engine))
            .find(EngineOption::can_run)
            .map(|able| able.engine);
        let options = vec![option];
        Err(Box::new(Refused { options, able }))
    }
}

/// No engine asked can run the machine.
#[derive(Debug)]
pub struct Refused {
    pub options: Vec<EngineOption>,
    /// Another one that can.
    pub able: Option<String>,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let able = self.able.iter();
        let able = able.map(|id| format!("{} can run it", engine_name(id)));
        let lines = self.options.iter().map(EngineOption::verdict);
        f.write_str(&lines.chain(able).collect::<Vec<_>>().join("\n"))
    }
}

impl std::error::Error for Refused {}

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

/// A machine put on an engine. Dropping it puts the machine back on the one
/// it was on, unless [`keep`](Self::keep) says it runs or the guest wrote to it.
pub struct Chosen<'a> {
    /// The engine's place in the list given.
    pub engine: usize,
    pub differences: Vec<Difference>,
    moved: Option<Moved<'a>>,
}

/// A machine this put on `to`, and the engine it was on.
struct Moved<'a> {
    dir: PathBuf,
    before: String,
    to: &'a dyn Engine,
    /// What `to` read of the guest's writes before it ran.
    had: Written,
}

/// The files with guest writes, and when each was last written.
type Written = Vec<(PathBuf, Option<SystemTime>)>;

fn written(engine: &dyn Engine, dir: &MachineDir, file: &MachineFile) -> Written {
    let writes = file.drive.iter().flat_map(|d| engine.guest_writes(dir, d));
    let files = writes.flat_map(|at| {
        let inside = at.read_dir().into_iter().flatten().flatten();
        let inside: Vec<_> = inside.map(|file| file.path()).collect();
        std::iter::once(at).chain(inside)
    });
    files
        .map(|path| {
            let time = path.metadata().and_then(|meta| meta.modified()).ok();
            (path, time)
        })
        .collect()
}

impl Chosen<'_> {
    pub fn keep(&mut self) {
        self.moved = None;
    }
}

impl Moved<'_> {
    fn undo(&self) -> Result<()> {
        let _lock = control::lock_for_edit(&self.dir, "changing its engine")?;
        let mut file = read_machine(&self.dir)?;
        let dir = MachineDir::new(&self.dir);
        // Only the engine that holds the guest's writes sees them.
        if written(self.to, &dir, &file) != self.had {
            return Ok(());
        }
        file.switch_engine(&self.before, &[]);
        write_machine(&self.dir, &file)
    }
}

impl Drop for Chosen<'_> {
    fn drop(&mut self) {
        let Some(moved) = self.moved.take() else {
            return;
        };
        if let Err(error) = moved.undo() {
            let before = &moved.before;
            eprintln!("warning: could not put the machine back on {before}: {error}");
        }
    }
}

/// Which of `engines` to run the machine in `dir` on, without changing it:
/// see [`put_on_engine`].
pub fn choose_engine<'a>(
    engines: &[&'a dyn Engine],
    dir: &Path,
    wanted: Option<&str>,
    stand_ins: &[String],
) -> Result<Chosen<'a>> {
    let (engine, differences) = View::read(engines, dir, stand_ins)?.choose(wanted)?;
    Ok(Chosen {
        engine,
        differences,
        moved: None,
    })
}

/// Refuse to run the machine in `dir` on `engine`, which none of `engines` is,
/// where one of those holds what the guest wrote to a disk.
pub fn check_guest_writes(engines: &[&dyn Engine], dir: &Path, engine: &str) -> Result<()> {
    let view = View::read(engines, dir, &[])?;
    let mut option = EngineOption {
        engine: engine.into(),
        problems: vec![],
        differences: vec![],
        remembered: false,
        shared_processors: vec![],
        unseen: vec![],
    };
    for drive in &view.file.drive {
        if let Some(held) = view.held_by_another(engine, drive, true) {
            let part = format!("drive/{}", drive.name);
            option
                .problems
                .push(Problem::new(held.code(), &part, held.message));
        }
    }
    if option.problems.is_empty() {
        return Ok(());
    }
    Err(Box::new(Refused {
        options: vec![option],
        able: None,
    }))
}

/// Put the stopped machine in `dir` on the engine `wanted` names, else its own,
/// else the first that can run it, and create the stores it has never had.
pub fn put_on_engine<'a>(
    engines: &[&'a dyn Engine],
    dir: &Path,
    wanted: Option<&str>,
    stand_ins: &[String],
) -> Result<Chosen<'a>> {
    let id = |chosen: &Chosen| engines[chosen.engine].info().id;
    let chosen = choose_engine(engines, dir, wanted, stand_ins)?;
    if read_machine(dir)?.engine.id == id(&chosen) {
        return Ok(chosen);
    }
    // Asked again under the lock: another client may have changed the machine.
    let _lock = control::lock_for_edit(dir, "changing its engine")?;
    let view = View::read(engines, dir, stand_ins)?;
    let (index, differences) = view.choose(wanted)?;
    let mut chosen = Chosen {
        engine: index,
        differences,
        moved: None,
    };
    let (engine, id) = (engines[index], id(&chosen));
    let file = &view.file;
    if file.engine.id == id {
        return Ok(chosen);
    }
    let build = engine.describe()?.build(&file.machine)?;
    let left = view.left(&id, &build);
    let mut file = view.file;
    file.record_processor(&build);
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
    file.switch_engine(&id, &left);
    let checked = crate::check(engine, dir, &file).and_then(|_| write_machine(dir, &file));
    if let Err(error) = checked {
        for store in missing {
            let _ = std::fs::remove_file(stores::state_path(dir, store));
        }
        return Err(error);
    }
    chosen.moved = Some(Moved {
        dir: dir.to_path_buf(),
        before,
        to: engine,
        had: written(engine, &view.dir, &file),
    });
    Ok(chosen)
}
