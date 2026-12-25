//! Edits to a stopped machine. Every step of a batch is applied to a copy
//! of `machine.toml` under the machine's edit lock; the file and the stores
//! are written only when every step succeeded.

use crate::fold::Held;
use crate::inspect::check;
use crate::modules::{self, Edited, ModuleChange, Relocated};
use crate::spec::{DriveRequest, GraphicsRequest, NetworkChange, NetworkMode};
use crate::Report;
use origami_engine::{Description, Engine, EngineStores};
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine;
use origami_machine::{
    addressing, control, describe, graphics, nvram, read_machine, serial, shares, stores,
    vocabulary, Build, Drive, MachineFile, Network, PortForward, Result, Share,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Change {
    SetGraphics(GraphicsRequest),
    /// The serial line the console uses; none for the machine's default.
    SetConsole(Option<String>),
    /// Guest RTC mode (`host`, `vm`, or ISO-8601 timestamp); none clears it.
    SetRtc(Option<String>),
    /// Bind a secondary UART or parallel port (`plp0`) to a socket.
    BindPort(origami_machine::PortBinding),
    UnbindPort(String),
    /// Draw on the host GPU. Refused to turn on for a machine whose boards
    /// cannot, or that another engine runs.
    SetHostGpu(bool),
    /// PROM environment variables, as name and value.
    SetNvram(Vec<(String, String)>),
    SetNetwork(NetworkChange),
    /// The machine's station address.
    SetMac(String),
    AddForward(PortForward),
    RemoveForward(String),
    AddShare {
        name: String,
        host_dir: PathBuf,
    },
    RemoveShare(String),
    AttachDrive(DriveRequest),
    DetachDrive(String),
    /// Write a disk with what the guest wrote outside its image to a new image
    /// that every engine reads, and use that.
    FoldDrive(String),
    /// A new, empty system disk in the engine's preferred format.
    CreateDisk {
        size_mib: u64,
    },
    /// The CPUs per node, and on an O2 the processor module. The node flash
    /// of other machines records the module at creation, so there naming
    /// another is refused.
    SetProcessor {
        module: Option<String>,
        cpus_per_node: Option<u32>,
    },
    /// Change the machine's modules and cables. What a module holds goes with it
    /// when it moves, and stays in the machine's folder when it is removed.
    EditModules(ModuleChange),
    /// Memory per node in MiB, from the list the machine's configuration accepts.
    SetMemory(u32),
    /// Machine settings, as `create --set` takes them. Each replaces the
    /// machine's value for that name; the others stay.
    SetSettings(BTreeMap<String, String>),
}

impl Change {
    /// What the edit lock's refusal says the machine must not be doing.
    fn action(&self) -> &'static str {
        match self {
            Self::SetGraphics(_) => "changing its graphics",
            Self::SetConsole(_) => "changing its console",
            Self::SetRtc(_) => "changing its clock",
            Self::BindPort(_) | Self::UnbindPort(_) => "changing its port bindings",
            Self::SetHostGpu(_) => "changing its GPU-accelerated graphics",
            Self::SetNvram(_) => "reading or changing its NVRAM",
            Self::SetMac(_) => "changing its station address",
            Self::SetNetwork(_) | Self::AddForward(_) | Self::RemoveForward(_) => {
                "changing its network"
            }
            Self::AddShare { .. } | Self::RemoveShare(_) => "changing its shares",
            Self::AttachDrive(_) | Self::CreateDisk { .. } => "changing drives",
            Self::DetachDrive(_) => "detaching a drive",
            Self::FoldDrive(_) => "folding a drive",
            Self::SetProcessor { .. } => "changing its processor",
            Self::EditModules(_) => "changing its modules",
            Self::SetMemory(_) => "changing its memory",
            Self::SetSettings(_) => "changing its settings",
        }
    }
}

/// Whether `file`'s engine can draw on the host GPU and one of its boards does.
pub(crate) fn host_gpu_offered(offer: &Build, file: &MachineFile) -> bool {
    file.engine.id == origami_machine::model::QEMU_ENGINE
        && !graphics::host_gpu_properties(offer, &file.pipe).is_empty()
}

/// The CPUs per node `SetProcessor` accepts for the machine of `offer`.
pub(crate) fn cpu_counts(machines: &Description, offer: &Build) -> Vec<u32> {
    let options = machines.machine(&offer.product).map(|m| &m.processors);
    let mut options = options.into_iter().flatten();
    let option = options.find(|option| option.id == offer.processor.id);
    let mut counts = option.map_or_else(Vec::new, |option| option.cpus_per_node.clone());
    // A board without processors is a choice for a module, not for them all.
    counts.retain(|count| *count > 0);
    counts.sort_unstable();
    counts
}

/// What a guest runs, as root, to forget the address of its old network.
pub const CLEAR_LEASE: &str = "rm /var/adm/proclaim.lease_info* /etc/resolv.conf";

/// Apply `change` to the stopped machine in `dir`.
pub fn apply_change(engine: &dyn Engine, dir: &Path, change: &Change) -> Result<Report> {
    apply_changes(engine, dir, std::slice::from_ref(change))
}

/// Apply `changes` in order to the stopped machine in `dir`. Either all of
/// them take effect, or the machine file and its stores are untouched.
pub fn apply_changes(engine: &dyn Engine, dir: &Path, changes: &[Change]) -> Result<Report> {
    let copied = &|_: &str, _, _| Ok(());
    apply_changes_with(engine, dir, changes, |_| Ok(()), || Ok(()), |_| {}, copied)
}

/// Hears the drive being folded, the bytes copied and the size, and can stop it.
pub(crate) type Copied<'a> = &'a dyn Fn(&str, u64, u64) -> Result<()>;

/// `ready` runs once every change is prepared and none is made, and can still refuse.
pub(crate) fn apply_changes_with(
    engine: &dyn Engine,
    dir: &Path,
    changes: &[Change],
    before: impl FnOnce(&origami_machine::MachineFile) -> Result<()>,
    ready: impl FnOnce() -> Result<()>,
    after: impl FnOnce(&origami_machine::MachineFile),
    copied: Copied,
) -> Result<Report> {
    let Some(first) = changes.first() else {
        return Ok(Report::default());
    };
    let _lock = control::lock_for_edit(dir, first.action())?;
    let mut staged = Staged {
        engine,
        dir,
        file: read_machine(dir)?,
        dirty: false,
        store: None,
        addressed: vec![],
        created: vec![],
        folded: vec![],
        copied,
        moves: vec![],
        locks: vec![],
        report: Report::default(),
    };
    let original = staged.file.clone();
    before(&original)?;
    let result = (|| -> Result<()> {
        for change in changes {
            staged.step(change)?;
        }
        ready()?;
        staged.commit()
    })();
    match result {
        Ok(()) => {
            for held in &staged.folded {
                if let Err(error) = held.retire() {
                    let at = held.at.display();
                    let line = format!("cannot remove {at}, which is no longer used: {error}");
                    staged.report.warning(line);
                }
            }
            after(&original);
            Ok(staged.report)
        }
        Err(error) => {
            for path in &staged.created {
                let _ = fs::remove_file(path);
            }
            for held in &staged.folded {
                let _ = held.forget();
            }
            Err(error)
        }
    }
}

/// The variables of the NVRAM of the stopped machine in `dir`, or the one
/// named. Takes the edit lock, as changing them does.
pub fn nvram_read(engine: &dyn Engine, dir: &Path, name: Option<&str>) -> Result<Report> {
    let _lock = control::lock_for_edit(dir, "reading or changing its NVRAM")?;
    let loaded = crate::inspect::open(engine, dir)?;
    let store = nvram::open(dir, &loaded.build()?)?;
    let mut report = Report::default();
    match name {
        None => {
            for (name, value) in store.variables() {
                report.detail(format!("{name}={value}"));
            }
        }
        Some(name) => {
            let (name, value) = store.get(name)?;
            report.detail(format!("{name}={value}"));
        }
    }
    Ok(report)
}

struct Staged<'a> {
    engine: &'a dyn Engine,
    dir: &'a Path,
    file: MachineFile,
    dirty: bool,
    /// The NVRAM and the machine it was read as, opened by the first step that
    /// changes it and saved last.
    store: Option<(nvram::Store, Build)>,
    /// The stores that hold the machine's new address.
    addressed: Vec<(PathBuf, Vec<u8>)>,
    /// Files made on the way, removed if a later step fails.
    created: Vec<PathBuf>,
    /// The writes that new images now have, dropped once the machine uses those.
    folded: Vec<Held>,
    copied: Copied<'a>,
    /// The stores that take other names with the machine file.
    moves: Vec<(String, String)>,
    /// Held until the machine file is written.
    locks: Vec<origami_machine::control::EditLock>,
    report: Report,
}

impl Staged<'_> {
    fn check(&self) -> Result<Arc<Description>> {
        // A machine whose images are elsewhere can still be changed, and has
        // to be, to be given them.
        let mut file = self.file.clone();
        file.drive.retain(|drive| !drive.image.is_empty());
        if self.moves.is_empty() {
            return check(self.engine, self.dir, &file);
        }
        // Its stores do not have their new names yet.
        let machines = self.engine.describe()?;
        let mut problems = machines.check(&file);
        if problems.is_empty() {
            let build = machines.build(&file.machine)?;
            let machine = Machine::from_file(&machines, &file)?;
            problems = self.engine.problems(&machine, &build);
        }
        match problems.is_empty() {
            true => Ok(machines),
            false => Err(describe::join(problems)),
        }
    }

    fn build(&self, machines: &Description) -> Result<Build> {
        machines.build(&self.file.machine)
    }

    fn step(&mut self, change: &Change) -> Result<()> {
        match change {
            Change::SetGraphics(request) => self.set_graphics(request),
            Change::SetConsole(port) => {
                self.file.machine.console = port.clone();
                let machines = self.check()?;
                let offer = self.build(&machines)?;
                let console = self.file.machine.console.as_deref();
                let line = format!(
                    "console: {}",
                    console.map_or_else(|| serial::default_console(&offer), Ok)?
                );
                self.report.result(line);
                self.dirty = true;
                Ok(())
            }
            Change::SetRtc(rtc) => {
                if let Some(value) = rtc.as_deref() {
                    origami_machine::parse_rtc(value)?;
                }
                self.file.machine.rtc = rtc.clone();
                let label = rtc.as_deref().unwrap_or("default");
                self.report.result(format!("rtc: {label}"));
                self.dirty = true;
                Ok(())
            }
            Change::BindPort(binding) => {
                let machines = self.check()?;
                let offer = self.build(&machines)?;
                origami_machine::validate_ports(&offer, std::slice::from_ref(binding))?;
                if let Some(existing) = self.file.port.iter_mut().find(|p| p.name == binding.name) {
                    *existing = binding.clone();
                } else {
                    self.file.port.push(binding.clone());
                }
                self.check()?;
                self.report.result(format!(
                    "port {} -> {} ({})",
                    binding.name, binding.socket, binding.protocol
                ));
                self.dirty = true;
                Ok(())
            }
            Change::UnbindPort(name) => {
                let before = self.file.port.len();
                self.file.port.retain(|p| &p.name != name);
                if self.file.port.len() == before {
                    return Err(format!("port {name} is not bound; see origami port ls").into());
                }
                self.check()?;
                self.report.result(format!("unbound {name}"));
                self.dirty = true;
                Ok(())
            }
            Change::SetHostGpu(on) => self.set_host_gpu(*on),
            Change::SetNvram(settings) => {
                if self.store.is_none() {
                    let machines = self.check()?;
                    let offer = self.build(&machines)?;
                    self.store = Some((nvram::open(self.dir, &offer)?, offer));
                }
                let (store, _) = self.store.as_mut().expect("store just opened");
                let mut names = Vec::new();
                for (name, value) in settings {
                    names.push(store.set(name, value)?);
                }
                for name in names {
                    let line = format!("{name}={}", store.get(name)?.1);
                    self.report.detail(line);
                }
                Ok(())
            }
            Change::SetNetwork(network) => self.set_network(network),
            Change::SetMac(mac) => self.set_mac(mac),
            Change::AddForward(forward) => {
                self.file.network.forward.push(forward.clone());
                self.check()?;
                self.report
                    .result(format!("forward added: {}", forward.name));
                self.dirty = true;
                Ok(())
            }
            Change::RemoveForward(name) => {
                let count = self.file.network.forward.len();
                self.file
                    .network
                    .forward
                    .retain(|forward| &forward.name != name);
                if self.file.network.forward.len() == count {
                    return Err(format!("unknown forward: {name}").into());
                }
                self.check()?;
                self.report.result(format!("forward removed: {name}"));
                self.dirty = true;
                Ok(())
            }
            Change::AddShare { name, host_dir } => self.add_share(name, host_dir),
            Change::RemoveShare(name) => {
                let count = self.file.share.len();
                self.file.share.retain(|share| &share.name != name);
                if self.file.share.len() == count {
                    return Err(format!("unknown share: {name}").into());
                }
                self.check()?;
                self.report.result(format!("share removed: {name}"));
                self.dirty = true;
                Ok(())
            }
            Change::AttachDrive(request) => {
                let path = dunce::canonicalize(&request.file).map_err(|error| {
                    format!("cannot open image {}: {error}", request.file.display())
                })?;
                let kind = request.kind.as_str();
                // A file inside the machine's folder stays valid when the folder moves.
                let inside = dunce::canonicalize(self.dir)
                    .ok()
                    .and_then(|dir| path.strip_prefix(dir).ok().map(Path::to_path_buf));
                let image = match inside {
                    Some(rel) => rel
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/"),
                    None => path.display().to_string(),
                };
                let drive = Drive {
                    name: format!(
                        "{kind}{}",
                        crate::ScsiAddress {
                            bus: request.bus,
                            target: request.target,
                        }
                    ),
                    kind: kind.into(),
                    bus: request.bus,
                    target: request.target,
                    image,
                    read_only: request.kind == crate::DriveKind::Cdrom,
                    overlay: request.overlay,
                    vendor: request.vendor.clone(),
                    product: request.product.clone(),
                    serial: request.serial.clone(),
                    vendor_specific: request.vendor_specific.clone(),
                };
                // The machine's own drive, which came here without its image.
                let waiting = self.file.drive.iter_mut().find(|old| {
                    old.image.is_empty()
                        && (&old.kind, old.bus, old.target)
                            == (&drive.kind, drive.bus, drive.target)
                });
                match waiting {
                    Some(old) => {
                        let old_drive = std::mem::replace(old, drive);
                        old.name = old_drive.name;
                        old.vendor = old.vendor.take().or(old_drive.vendor);
                        old.product = old.product.take().or(old_drive.product);
                        old.serial = old.serial.take().or(old_drive.serial);
                        old.vendor_specific =
                            old.vendor_specific.take().or(old_drive.vendor_specific);
                    }
                    None => self.file.drive.push(drive),
                }
                self.check()?;
                if request.kind == crate::DriveKind::Tape && !origami_media::tap::is_tap(&path)? {
                    return Err(format!(
                        "{} is not a SIMH .tap tape image; a plain file such as a .tar must \
                         be framed as .tap before the guest can read it",
                        path.display()
                    )
                    .into());
                }
                self.report.result(format!("attached {}", path.display()));
                self.dirty = true;
                Ok(())
            }
            Change::DetachDrive(name) => {
                let index = self.drive_named(name)?;
                self.file.drive.remove(index);
                self.check()?;
                self.report.result(format!("detached {name}"));
                self.dirty = true;
                Ok(())
            }
            Change::FoldDrive(name) => self.fold_drive(name),
            Change::CreateDisk { size_mib } => self.create_disk(*size_mib),
            Change::SetProcessor {
                module,
                cpus_per_node,
            } => self.set_processor(module.as_deref(), *cpus_per_node),
            Change::EditModules(change) => self.edit_modules(change),
            Change::SetMemory(mib) => self.set_memory(*mib),
            Change::SetSettings(settings) => self.set_settings(settings),
        }
    }

    fn set_processor(&mut self, module: Option<&str>, cpus_per_node: Option<u32>) -> Result<()> {
        let machines = self.check()?;
        let mut offer = self.build(&machines)?;
        let (names, product) = (vocabulary::get(), &offer.product);
        let fitted = names.processor_id(&offer.processor.id, product);
        let same = |module: &&str| names.processor_id(module, product) == fitted;
        let module = module.filter(|module| !same(module));
        let replaceable = vocabulary::get().replaceable_processor(&offer.product);
        if let (Some(module), true) = (module, replaceable) {
            offer = origami_machine::profiles::with_processor(&machines, &offer, module)?;
            self.file.machine.processor = None;
            self.file.record_processor(&offer);
            self.check()?;
            let label = &offer.processor.id;
            self.report.result(format!("processor: {label}"));
            self.dirty = true;
        } else if let Some(module) = module {
            return Err(format!(
                "this machine was made with {}, and its node flash records the processor \
                 module, so {module} needs a new machine",
                offer.processor.id
            )
            .into());
        }
        let Some(cpus) = cpus_per_node.filter(|cpus| [*cpus] != offer.cpus_per_node[..1]) else {
            if module.is_none() {
                self.report.result("processor unchanged");
            }
            return Ok(());
        };
        let offered = cpu_counts(&machines, &offer);
        if !offered.contains(&cpus) {
            return Err(format!(
                "{} with {} takes {} CPUs per node, not {cpus}",
                offer.product,
                offer.processor.id,
                offered
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(" or ")
            )
            .into());
        }
        let machine = &mut self.file.machine;
        let listed = machine.modules.iter_mut().flat_map(|m| &mut m.nodes);
        for board in machine.nodes.iter_mut().chain(listed) {
            // One without any has only memory.
            if *board > 0 {
                *board = cpus;
            }
        }
        self.check()?;
        self.report
            .result(format!("processor: {cpus} CPUs per node"));
        self.dirty = true;
        Ok(())
    }

    fn edit_modules(&mut self, change: &ModuleChange) -> Result<()> {
        if !self.moves.is_empty() {
            return Err("give every change to the modules at once".into());
        }
        let machines = self.check()?;
        let old = self.build(&machines)?;
        let machine = machines.machine(&old.product).ok_or("no such machine")?;
        if machines.modules.is_empty() {
            let engine = &self.file.engine.id;
            return Err(format!("a change of its modules needs a newer {engine}").into());
        }
        let mut edited = Edited::new(&self.file, &old, machine)?;
        for edit in &change.edits {
            edited.apply(edit)?;
        }
        let moved = edited.moved.clone();
        let mut file = self.file.clone();
        edited.store(&mut file, &old)?;
        if file.machine == self.file.machine {
            self.report.result("modules unchanged");
            return Ok(());
        }
        let new = machines.build(&file.machine)?;
        let (old, new, moved) = (&old, &new, &moved);
        for setting in (Relocated { old, new, moved }).apply(&mut file)? {
            self.report.note(format!("{setting} went with its module"));
        }
        self.file = file;
        self.moves.extend(stores::renames(old, moved));
        let mut missing = vec![];
        for store in &new.stores {
            let file = store.file();
            if self.moves.iter().any(|(_, to)| *to == file) {
                continue;
            }
            // One that moves away frees its name only with the machine file.
            if self.moves.iter().any(|(from, _)| *from == file) {
                missing.push((store, format!("{file}.new")));
            } else if !stores::state_path(self.dir, store).is_file() {
                missing.push((store, file));
            }
        }
        stores::add_as(
            &EngineStores(self.engine),
            self.dir,
            new,
            &missing,
            "state.modules",
            (change.boot_prom.as_deref(), change.io_prom.as_deref()),
        )?;
        for (store, made) in missing {
            let file = store.file();
            self.created.push(self.dir.join("state").join(&made));
            self.report.detail(format!("made state/{file}"));
            if made != file {
                self.moves.push((made, file));
            }
        }
        self.check()?;
        let mut kept = vec![];
        for store in &old.stores {
            let had = store.file();
            let renamed = self.moves.iter().find(|(from, _)| *from == had);
            let file = renamed.map_or(had, |(_, to)| to.clone());
            if !new.stores.iter().any(|new| new.file() == file) {
                self.report.detail(format!("kept state/{file}"));
                if let Some(at) = store
                    .at
                    .as_ref()
                    .filter(|at| !store.read_only && !kept.contains(at))
                {
                    kept.push(at);
                    self.report.note(format!(
                        "what the firmware at {at} remembers stays in the machine's folder for when it comes back"
                    ));
                }
            }
        }
        self.report
            .result(format!("modules: {}", modules::describe(new)));
        self.dirty = true;
        Ok(())
    }

    fn set_memory(&mut self, mib: u32) -> Result<()> {
        if self.file.machine.memory_per_node == format!("{mib}MiB") {
            self.report.result("memory unchanged");
            return Ok(());
        }
        self.file.machine.memory_per_node = format!("{mib}MiB");
        self.check()?;
        self.report.result(format!(
            "memory: {mib}MiB per node; the guest sees it at its next boot"
        ));
        self.dirty = true;
        Ok(())
    }

    fn set_settings(&mut self, settings: &BTreeMap<String, String>) -> Result<()> {
        let machines = self.check()?;
        let offer = self.build(&machines)?;
        let mut inputs = self.file.machine.inputs.clone();
        inputs.extend(settings.clone());
        let inputs = origami_machine::settings::resolve(&machines, &offer, inputs)?;
        if inputs == self.file.machine.inputs {
            self.report.result("settings unchanged");
            return Ok(());
        }
        self.file.machine.inputs = inputs;
        self.check()?;
        for (name, value) in settings {
            self.report.detail(format!("{name}={value}"));
        }
        self.report
            .result("settings changed; the guest sees them at its next boot");
        self.dirty = true;
        Ok(())
    }

    fn set_host_gpu(&mut self, on: bool) -> Result<()> {
        if on {
            if self.file.engine.id != origami_machine::model::QEMU_ENGINE {
                return Err("GPU-accelerated graphics needs the QEMU engine; this machine runs on another engine.".into());
            }
            let machines = self.check()?;
            let offer = self.build(&machines)?;
            if !host_gpu_offered(&offer, &self.file) {
                return Err(
                    "This machine has no graphics board that supports GPU-accelerated graphics."
                        .into(),
                );
            }
        }
        if self.file.engine.host_gpu() == on {
            self.report.result("GPU-accelerated graphics unchanged");
            return Ok(());
        }
        self.file.engine.set_host_gpu(on);
        self.report.result(format!(
            "GPU-accelerated graphics: {}; it takes effect at the machine's next start",
            if on { "on" } else { "off" }
        ));
        self.dirty = true;
        Ok(())
    }

    fn set_graphics(&mut self, args: &GraphicsRequest) -> Result<()> {
        let machines = self.check()?;
        let offer = self.build(&machines)?;
        if args.product.is_none() {
            return Err("name the graphics with --graphics PRODUCT or --graphics none".into());
        }
        let mut request = args.request();
        // Changing a setting of the pipe it has keeps that pipe's other values.
        if let Some(current) = self.file.pipe.iter().find(|pipe| {
            request.product == Some(pipe.product.as_str())
                && request.slot.is_none_or(|slot| slot == pipe.slot)
        }) {
            let mut settings = current.settings.clone();
            settings.append(&mut request.settings);
            request.settings = settings;
            request.slot = Some(&current.slot);
        }
        let pipes = graphics::select(&offer, &request)?;
        if pipes == self.file.pipe {
            self.report.result("graphics unchanged");
            return Ok(());
        }
        graphics::check_change(&offer, &self.file.pipe, &pipes)?;
        self.file.pipe = pipes;
        self.check()?;
        self.report
            .result("graphics changed; the guest sees them at its next boot");
        self.dirty = true;
        Ok(())
    }

    fn set_mac(&mut self, mac: &str) -> Result<()> {
        let machines = self.engine.describe()?;
        self.locks.push(origami_machine::emu_id::lock(self.dir)?);
        origami_machine::ensure_machine_mac(&machines, self.dir, &mut self.file, Some(mac))?;
        self.check()?;
        let build = machines.build(&self.file.machine)?;
        self.addressed = self.engine.with_station_address(self.dir, &build, mac)?;
        self.report
            .result(format!("MAC: {}", mac.to_ascii_lowercase()));
        self.advise_of_host_id(&build);
        self.dirty = true;
        Ok(())
    }

    fn advise_of_host_id(&mut self, build: &Build) {
        if origami_machine::emu_id::host_id_follows_mac(build) {
            self.report.push(
                crate::Kind::Advice,
                "The guest's host id comes from this address, so licences tied to the old one stop working.",
            );
        }
    }

    fn set_network(&mut self, change: &NetworkChange) -> Result<()> {
        use NetworkMode::{Private, Tap, User, Vmnet};
        let mode = change.mode;
        let old_subnet = addressing::Addresses::of(&self.file)?;
        let old_mode = std::mem::take(&mut self.file.network.mode);
        self.file.network = Network {
            mode: mode.as_str().into(),
            endpoint: change.endpoint.clone(),
            interface: change.interface.clone(),
            forward: self.file.network.forward.clone(),
            share_address: change.share_address.clone(),
            subnet: change
                .subnet
                .clone()
                .or_else(|| self.file.network.subnet.clone()),
        };
        let machines = self.engine.describe()?;
        // Held until machine.toml is written, so no other mint rescans
        // the siblings before this emu-id is on disk.
        self.locks.push(origami_machine::emu_id::lock(self.dir)?);
        // User and none networking run without one; the rest need it.
        let assigned = if matches!(mode, Private | Tap | Vmnet) {
            origami_machine::ensure_machine_mac(
                &machines,
                self.dir,
                &mut self.file,
                change.mac.as_deref(),
            )?
        } else {
            origami_machine::set_machine_mac(
                &machines,
                self.dir,
                &mut self.file,
                change.mac.as_deref(),
            )?;
            None
        };
        self.check()?;
        if let Some(mac) = assigned.as_ref().or(change.mac.as_ref()) {
            let build = machines.build(&self.file.machine)?;
            self.addressed = self.engine.with_station_address(self.dir, &build, mac)?;
            if change.mac.is_some() {
                self.advise_of_host_id(&build);
            }
        }
        if let Some(mac) = assigned {
            self.report.result(format!("assigned MAC {mac}"));
        }
        self.report.result(format!("network: {}", mode.as_str()));
        let mut advised = false;
        if matches!(mode, User | Private) {
            let subnet = addressing::Addresses::of(&self.file)?;
            self.report.detail(format!("subnet: {}", subnet.cidr()));
            if subnet != old_subnet {
                advised = true;
                self.report.push(
                    crate::Kind::Advice,
                    format!(
                        "A guest that booted on {} keeps its old address until, as root in IRIX, \
                         you run {CLEAR_LEASE} and restart it.",
                        old_subnet.cidr()
                    ),
                );
            }
        }
        if !advised
            && mode != NetworkMode::None
            && !matches!(old_mode.as_str(), "none" | "")
            && old_mode != mode.as_str()
        {
            self.report.push(
                crate::Kind::Advice,
                format!(
                    "A guest that ran on the old network keeps its address until, as root in IRIX, \
                     you run {CLEAR_LEASE} and restart it."
                ),
            );
        }
        if mode != User && !self.file.network.forward.is_empty() {
            self.report
                .detail(format!("forwards inactive in {} mode", mode.as_str()));
        }
        self.dirty = true;
        Ok(())
    }

    fn add_share(&mut self, name: &str, host_dir: &Path) -> Result<()> {
        let path = std::path::absolute(host_dir)?;
        if !path.is_dir() {
            return Err(format!("{} is not a directory", host_dir.display()).into());
        }
        shares::check_name(name)?;
        if self.file.share.iter().any(|share| share.name == name) {
            return Err(format!(
                "share {name} exists; remove it first: origami share rm -m {} {name}",
                self.dir.display()
            )
            .into());
        }
        self.file.share.push(Share {
            name: name.into(),
            path,
        });
        self.check()?;
        let share = self.file.share.last().expect("share just added");
        self.report.result(format!("share added: {name}"));
        for line in shares::mount_lines(&self.file, share)? {
            self.report.detail(line);
        }
        self.dirty = true;
        Ok(())
    }

    fn drive_named(&self, name: &str) -> Result<usize> {
        let named = |(_, drive): &(usize, &Drive)| drive.name == name;
        let mut matches = self.file.drive.iter().enumerate().filter(named);
        match (matches.next(), matches.count()) {
            (Some((index, _)), 0) => Ok(index),
            (first, more) => {
                let found = more + usize::from(first.is_some());
                Err(format!("expected one drive named {name}, found {found}").into())
            }
        }
    }

    fn fold_drive(&mut self, name: &str) -> Result<()> {
        self.check()?;
        let index = self.drive_named(name)?;
        let dir = MachineDir::new(self.dir);
        let drive = self.file.drive[index].clone();
        let own = self.engine.guest_writes(&dir, &drive);
        let mut held = own.clone();
        let iris = origami_machine::iris_disk_writes(self.dir, &drive)?.into_iter();
        held.extend(iris.filter(|at| !own.contains(at)));
        let Some(at) = held.pop() else {
            let line = format!("{name} has nothing outside its image, {}", drive.image);
            self.report.result(line);
            return Ok(());
        };
        if let Some(other) = held.pop() {
            let (at, other) = (at.display(), other.display());
            return Err(format!(
                "{at} and {other} both hold writes to {name}; keep one and move the other away"
            )
            .into());
        }
        let held = Held::take(dir, drive, at)?;
        if !held.finished()? {
            let image = held.fold(&|done, size| (self.copied)(name, done, size))?;
            self.created.push(self.dir.join(&image));
            let base = held.dir.resolve(&held.drive.image);
            let mut unused = format!("this machine no longer uses {}", base.display());
            if !held.owned() {
                unused.push_str(&format!(" and {}", held.at.display()));
            }
            self.report.detail(unused);
            let folded = &mut self.file.drive[index];
            (folded.image, folded.overlay) = (image, false);
            self.check()?;
            self.dirty = true;
        }
        let line = format!(
            "{name} is {}, with what the guest wrote",
            self.file.drive[index].image
        );
        self.report.result(line);
        self.folded.push(held);
        Ok(())
    }

    fn create_disk(&mut self, size_mib: u64) -> Result<()> {
        let machines = self.check()?;
        let offer = self.build(&machines)?;
        if self.file.drive.iter().any(|d| d.name == "system") {
            return Err("system disk already attached".into());
        }
        if self
            .file
            .drive
            .iter()
            .any(|drive| drive.bus == 0 && drive.target == 1)
        {
            return Err("system disk target 1 is occupied".into());
        }
        if !offer.scsi_bus(0).is_some_and(|s| s.targets.contains(&1)) {
            return Err("this machine has no system disk target".into());
        }
        let path = self
            .engine
            .create_disk(&self.dir.join("drives/system"), size_mib)?;
        self.created.push(path.clone());
        self.file.drive.push(Drive {
            name: "system".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: format!("drives/{}", path.file_name().unwrap().to_string_lossy()),
            read_only: false,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        self.report.result(format!("created {}", path.display()));
        self.dirty = true;
        Ok(())
    }

    /// Write the stores, then move the machine's new files into place, so a
    /// failure on the way leaves the old ones.
    fn commit(&mut self) -> Result<()> {
        let moves = std::mem::take(&mut self.moves);
        let files = match self.dirty && moves.is_empty() {
            true => Some(origami_machine::files::Staged::new(self.dir, &self.file)?),
            false => None,
        };
        if let Some((store, build)) = &self.store {
            nvram::save(self.dir, build, store)?;
        }
        for (path, bytes) in &self.addressed {
            nvram::write_store(path, bytes)?;
        }
        if let Some(files) = files {
            files.publish()?;
        } else if self.dirty {
            stores::move_and_write(self.dir, &self.file, moves)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_machine::model::EngineChoice;

    /// The fixture machine list and the file of a new `preset` with its
    /// default pipes, run by `engine`.
    fn machine(preset: &str, engine: EngineChoice) -> (Description, MachineFile) {
        let reply = include_str!("../../../tests/fixtures/describe-mips64.json");
        let machines = Description::read("qemu", serde_json::from_str(reply).unwrap()).unwrap();
        let offer = origami_machine::preset(&machines, preset).unwrap().clone();
        let pipe = graphics::select(&offer, &Default::default()).unwrap();
        let file = MachineFile {
            format: origami_machine::MACHINE_FORMAT,
            machine: origami_machine::Machine {
                product: offer.product.clone(),
                nodes: offer.cpus_per_node.clone(),
                modules: vec![],
                cables: vec![],
                inputs: Default::default(),
                processor: None,
                memory_per_node: format!("{}MiB", offer.memory.default),
                console: None,
                rtc: None,
            },
            identity: None,
            network: Network::default(),
            pipe,
            drive: vec![],
            board: vec![],
            part: vec![],
            share: vec![],
            port: vec![],
            peripheral: vec![],
            number_file: vec![],
            firmware: None,
            firstboot: None,
            engine,
        };
        (machines, file)
    }

    #[test]
    fn host_gpu_is_offered_for_a_board_that_can_and_an_engine_that_has_it() {
        for (preset, engine, offered) in [
            ("fuel-1", EngineChoice::qemu(&[]), true),
            ("octane-impact", EngineChoice::qemu(&[]), true),
            ("origin200-1", EngineChoice::qemu(&[]), false),
            (
                "fuel-1",
                EngineChoice {
                    id: "iris".into(),
                    ..Default::default()
                },
                false,
            ),
        ] {
            let (machines, file) = machine(preset, engine);
            let offer = machines.build(&file.machine).unwrap();
            assert_eq!(host_gpu_offered(&offer, &file), offered, "{preset}");
        }
    }
}
