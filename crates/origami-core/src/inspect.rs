//! Reading a machine: opening it through an engine, validating it, showing
//! it and listing the description.

use crate::report::{collect, Incomplete};
use crate::{modules, Report};
use origami_engine::{Description, Engine};
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine;
use origami_machine::{
    addressing, graphics, listing, read_machine, serial, shares, vocabulary, Build, MachineFile,
    Result,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The machine directory `path` names, made canonical.
pub fn directory(path: &Path) -> Result<PathBuf> {
    dunce::canonicalize(path).map_err(|error| {
        format!("cannot open machine directory '{}': {error}. Use the directory you created with origami create", path.display()).into()
    })
}

/// A machine file that passed the engine's checks, with the description it
/// was checked against.
pub struct Loaded {
    pub dir: PathBuf,
    pub file: MachineFile,
    pub machines: Arc<Description>,
}

impl Loaded {
    pub fn build(&self) -> Result<Build> {
        self.machines.build(&self.file.machine)
    }
}

/// Check `file` through `engine` and return the description it was checked
/// against.
pub fn check(engine: &dyn Engine, dir: &Path, file: &MachineFile) -> Result<Arc<Description>> {
    let machines = engine.describe()?;
    let machine = Machine::from_file(&machines, file)?;
    engine
        .validate(&machine, &MachineDir::new(dir))
        .into_result()?;
    machines.build(&file.machine)?;
    Ok(machines)
}

/// Read the machine in `dir` and check it.
pub fn open(engine: &dyn Engine, dir: &Path) -> Result<Loaded> {
    let file = read_machine(dir)?;
    let machines = check(engine, dir, &file)?;
    Ok(Loaded {
        dir: dir.to_path_buf(),
        file,
        machines,
    })
}

/// The preset list: a table, every preset in detail, or one preset in
/// detail.
pub fn listing(
    engine: &dyn Engine,
    iris: Option<&dyn Engine>,
    preset: Option<&str>,
    all: bool,
) -> Result<String> {
    let machines = engine.describe()?;
    let iris = iris.map(|iris| iris.describe()).transpose()?;
    let iris = iris.as_deref();
    match (preset, all) {
        (Some(preset), _) => listing::detail(&machines, preset),
        (None, true) => listing::all_with(&machines, iris),
        (None, false) => listing::table_with(&machines, iris),
    }
}

/// Check the machine in `dir`: the warnings, then the verdict.
pub fn validate(engine: &dyn Engine, dir: &Path) -> Result<Report> {
    let loaded = open(engine, dir)?;
    let (machines, file) = (&loaded.machines, &loaded.file);
    origami_machine::peripherals::refuse(file)?;
    let id = engine.info().id;
    crate::choose_engine(&[engine], dir, Some(&id), &[])?;
    let offer = loaded.build()?;
    check_prom(dir, file, &offer)?;
    let mut report = Report::default();
    let warnings = origami_machine::mac::duplicate_warnings(machines, dir, file)
        .into_iter()
        .chain(origami_machine::emu_id::duplicate_warnings(dir, file))
        .chain(origami_machine::emu_id::unconfigured_warnings(file));
    for warning in warnings {
        report.warning(warning);
    }
    let name = origami_machine::profiles::preset_name(machines, &offer, &file.pipe)
        .unwrap_or(&offer.product);
    let cpus = listing::plural(offer.cpus, "CPU");
    report.result(match &file.machine.processor {
        Some(processor) => format!("valid: {name} ({cpus}, {processor})"),
        None => format!("valid: {name} ({cpus})"),
    });
    Ok(report)
}

/// Refuse a PROM kept in the machine that is not the one it was made with.
fn check_prom(dir: &Path, file: &MachineFile, build: &Build) -> Result<()> {
    let Some(store) = build.stores.iter().find(|store| store.is_prom()) else {
        return Ok(());
    };
    let record = file.firmware.as_ref().and_then(|f| f.boot_prom.as_ref());
    let path = origami_machine::stores::state_path(dir, store);
    let found = origami_machine::sha256_file(&path)?;
    match record {
        Some(image) if image.sha256 != found => Err(format!(
            "{} is not the {} the machine was made with: its SHA-256 is {found}, not {}. Delete \
             it and give the PROM again with origami config upgrade -m {} --prom FILE",
            path.display(),
            image.kind,
            image.sha256,
            dir.display()
        )
        .into()),
        _ => Ok(()),
    }
}

/// What `origami show` says about the machine in `dir`.
pub fn show(engine: &dyn Engine, dir: &Path) -> std::result::Result<Report, Incomplete> {
    collect(|report| {
        let Loaded { file, machines, .. } = open(engine, dir)?;
        let offer = &machines.build(&file.machine)?;
        report.detail(format!(
            "{}: {}, {}, {} per node",
            file.machine.product,
            listing::plural(offer.cpus, "CPU"),
            listing::plural(offer.nodes, "node"),
            file.machine.memory_per_node,
        ));
        if offer.modules.len() > 1 {
            report.detail(format!("modules: {}", modules::describe(offer)));
        }
        if vocabulary::get().onboard_display(&offer.product) {
            report.detail("graphics: built into the machine");
        } else {
            for line in graphics::show_lines(offer, &file.pipe) {
                report.detail(line);
            }
        }
        report.detail(match &file.machine.processor {
            Some(id) => format!("processor: {} ({id})", offer.processor),
            None => format!("processor: {}", offer.processor),
        });
        let shipped = vocabulary::get().shipped_machine(offer, &file)?;
        report.detail(format!(
            "shipped: {}",
            crate::facade::shipped_text(&shipped)
        ));
        report.detail(format!("state: {}", dir.join("state").display()));
        let console = file.machine.console.as_deref();
        report.detail(format!(
            "console: {}",
            console.map_or_else(|| serial::default_console(offer), Ok)?
        ));
        report.detail(match offer.default_network() {
            Some(adapter) => format!(
                "network: {} ({}{})",
                file.network.mode,
                adapter
                    .interface
                    .as_deref()
                    .map_or_else(String::new, |name| format!("{name}, ")),
                adapter.chip()
            ),
            None => format!("network: {}", file.network.mode),
        });
        if matches!(file.network.mode.as_str(), "user" | "private") {
            report.detail(format!(
                "subnet: {}",
                addressing::Addresses::of(&file)?.cidr()
            ));
        }
        let extra_args = file.engine.extra_args();
        if !extra_args.is_empty() {
            report.detail(format!(
                "qemu extra-args (unsupported): {}",
                extra_args
                    .iter()
                    .map(|arg| origami_machine::shell_quote(arg))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
        for share in &file.share {
            report.detail(format!("share {}: {}", share.name, share.path.display()));
            if let Ok(lines) = shares::mount_lines(&file, share) {
                report.detail(format!("  {}", lines[1]));
            }
        }
        for forward in &file.network.forward {
            let status = if file.network.mode == "user" {
                ""
            } else {
                " (inactive until user networking)"
            };
            report.detail(format!(
                "forward {}: {} 127.0.0.1:{} -> guest:{}{}",
                forward.name, forward.protocol, forward.host_port, forward.guest_port, status
            ));
        }
        if let Some(identity) = &file.identity {
            report.detail(format!("identity MAC: {}", identity.mac));
            if let Some(emu_id) = identity.emu_id {
                report.detail(format!("emu-id: {emu_id}"));
            }
        }
        for drive in &file.drive {
            report.detail(format!(
                "{}: {} at {}:{} ({})",
                drive.name,
                drive.kind,
                offer.scsi_bus_name(drive.bus),
                drive.target,
                drive.image
            ));
        }
        Ok(())
    })
}
