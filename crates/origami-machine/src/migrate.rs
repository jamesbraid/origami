//! Upgrade machines from earlier formats. Format 1 kept a copy of the boot
//! PROM and let the launcher build flash and NVRAM files under its own
//! names. Format 2 machines predate the module controller NVRAM store.
//! Formats 1 to 3 name their graphics with one word, which becomes the
//! pipes the description describes; each step before 4 ends at format 4.
//! Formats 4 and 5 are read as they are where no file takes another name.

use crate::error::{Kind, Kinded};
use crate::graphics::Pipe;
use crate::model::{EngineChoice, FirmwareRecord, FirstBoot, QEMU_ENGINE};
use crate::modules::renumbered;
use crate::stores::StorePreparer;
use crate::vocabulary::{self, Topology};
use crate::{
    resolve, Build, Description, Drive, Identity, Machine, MachineFile, MachineInit, Network,
    PortBinding, Result, Share,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The `format` a machine.toml's `text` declares.
pub fn format(text: &str) -> Option<i64> {
    toml::from_str::<toml::Table>(text)
        .ok()?
        .get("format")?
        .as_integer()
}

/// Bring the stopped machine in `dir` to the current format, reading PROMs
/// from `prom` and `io_prom` or verified downloads where the upgrade needs
/// them. Returns what changes for the guest, or None for a machine that is
/// already current, which is left untouched. On failure machine.toml is
/// unchanged.
pub fn upgrade(
    stores: &dyn StorePreparer,
    dir: &Path,
    machines: &Description,
    prom: Option<&Path>,
    io_prom: Option<&Path>,
) -> Result<Option<Vec<String>>> {
    // A running machine, or another edit, holds this lock.
    let _lock = crate::control::lock_for_edit(dir, "upgrading it")?;
    let path = dir.join("machine.toml");
    let text = fs::read_to_string(&path).map_err(|error| {
        crate::error::Kinded::new(
            crate::error::Kind::NotFound,
            format!("cannot read {}: {error}", path.display()),
        )
    })?;
    let format = format(&text);
    let result = match format {
        Some(found) if found > i64::from(crate::MACHINE_FORMAT) => {
            return Err(Box::new(crate::TooNew {
                found,
                reads: crate::MACHINE_FORMAT,
                path: Some(path),
            }));
        }
        Some(1) => from_format1(stores, dir, machines, &text, prom, io_prom),
        Some(2) => from_format2(stores, dir, machines, &text, prom, io_prom),
        Some(3) => from_format3(stores, dir, machines, &text, prom, io_prom),
        Some(4..) => {
            return from_current(stores, dir, machines, &text, prom, io_prom).map_err(|error| {
                format!(
                    "cannot upgrade {}: {error}; its machine.toml is unchanged",
                    dir.display()
                )
                .into()
            });
        }
        _ => return Err(format!("{} has an unsupported format", path.display()).into()),
    };
    result.map(Some).map_err(|error| {
        format!(
            "cannot upgrade the format {} machine {}: {error}; its machine.toml is unchanged",
            format.unwrap_or_default(),
            dir.display()
        )
        .into()
    })
}

/// QEMU's init tool creates the storage, then the flash and NVRAM contents
/// the machine already has replace the fresh ones. The old files stay where
/// they are.
fn from_format1(
    stores: &dyn StorePreparer,
    dir: &Path,
    machines: &Description,
    text: &str,
    prom: Option<&Path>,
    io_prom: Option<&Path>,
) -> Result<Vec<String>> {
    let (file, own_prom, notes) = convert(dir, machines, text)?;
    let build = &machines.build(&file.machine)?;
    // Format 1 kept no IO PROM.
    let (prom, io_prom) = stores.firmware(build, Some(prom.unwrap_or(&own_prom)), io_prom)?;
    let init = MachineInit {
        stores,
        boot_prom: &prom,
        io_prom: io_prom.as_deref(),
    };
    install(dir, machines, &file, build, &init)?;
    Ok(notes)
}

/// Create the module controller NVRAM files a format 2 machine lacks. Their
/// first contents depend only on the machine, not on what the guest saved,
/// so a fresh file is the one create would have made. Any other missing
/// file holds guest state that cannot be rebuilt.
fn from_format2(
    stores: &dyn StorePreparer,
    dir: &Path,
    machines: &Description,
    text: &str,
    prom: Option<&Path>,
    io_prom: Option<&Path>,
) -> Result<Vec<String>> {
    let (file, notes) = upgrade_graphics(machines, toml::from_str(text)?)?;
    let build = &machines.build(&file.machine)?;
    let missing = missing(dir, build);
    // Only these hold nothing the guest saved, so a fresh file is right.
    if let Some(item) = missing
        .iter()
        .find(|item| item.initial != "controller-nvram" && item.initial != PIPE_FLASH)
    {
        return Err(format!(
            "missing machine state {}. Restore it from a backup",
            crate::stores::state_path(dir, item).display()
        )
        .into());
    }
    let proms = (prom, io_prom);
    crate::stores::add(stores, dir, build, &missing, "state.format3", proms)?;
    write(dir, &file, build)?;
    Ok(notes)
}

/// Whether an upgrade note only says how the machine's files are named, as
/// opposed to what its guest sees.
pub fn is_bookkeeping(note: &str) -> bool {
    [
        "topology ",
        "input ",
        "network ",
        "machine.toml ",
        "removed setting ",
    ]
    .iter()
    .any(|start| note.starts_with(start))
}

/// Bring a machine of format 4 or later up to date, with the flash store each
/// InfiniteReality pipe may lack. Returns None when it needs nothing.
fn from_current(
    stores: &dyn StorePreparer,
    dir: &Path,
    machines: &Description,
    text: &str,
    prom: Option<&Path>,
    io_prom: Option<&Path>,
) -> Result<Option<Vec<String>>> {
    let Some(old) = format(text).filter(|old| *old < i64::from(crate::MACHINE_FORMAT)) else {
        let mut file = crate::read_machine(dir)?;
        let before = file.clone();
        let mut notes = remove_retired(machines, &mut file)?;
        let added = add_replaceable(stores, dir, machines, &mut file, prom, io_prom)?;
        notes.extend(added.unwrap_or_default());
        if file != before {
            crate::write_machine(dir, &file)?;
        }
        return Ok((!notes.is_empty()).then_some(notes));
    };
    let table: toml::Table = toml::from_str(text)?;
    let machine = old_machine(&table)?;
    let renamed = machine.renames_files();
    let mut file = file_from_table(table)?;
    let mut notes = remove_retired(machines, &mut file)?;
    notes.extend(machine.changes()?);
    let build = &machines.build(&file.machine)?;
    place_slots(&mut file, build);
    if build.listed || !notes.is_empty() {
        // The changed machine has to keep its storage: QEMU refuses a state
        // directory that lacks an item.
        if let Some(item) = missing(dir, build).iter().find(|item| !item.replaceable()) {
            return Err(format!(
                "{} lacks {}.raw that the machine needs; recreate the machine",
                dir.display(),
                item.name
            )
            .into());
        }
        crate::graphics::validate(build, &file.pipe)?;
        crate::settings::validate(machines, build, &file.machine.inputs)?;
    }
    notes.extend(
        add_replaceable(stores, dir, machines, &mut file, prom, io_prom)?.unwrap_or_default(),
    );
    notes.extend(network_note(&file));
    write(dir, &file, build)?;
    let older = match renamed {
        true => ". Older Origami releases would not find the renamed files under state/ with it",
        false => ", which older Origami releases can read",
    };
    notes.push(format!(
        "machine.toml is now format {}, with what is about this computer in host.toml; the \
         format {old} file is kept as machine.toml.format{old}{older}",
        crate::MACHINE_FORMAT,
    ));
    Ok(Some(notes))
}

/// Drop the retired settings the machine's engine no longer takes.
fn remove_retired(machines: &Description, file: &mut MachineFile) -> Result<Vec<String>> {
    let build = machines.build(&file.machine)?;
    let mut notes = vec![];
    for name in crate::settings::RETIRED {
        if build.setting(name).is_none() {
            if let Some(value) = file.machine.inputs.remove(*name) {
                notes.push(format!(
                    "removed setting {name}={value}, which QEMU retired"
                ));
            }
        }
    }
    Ok(notes)
}

/// Name the slots of a machine that lists its modules by them.
fn place_slots(file: &mut MachineFile, build: &Build) {
    let pipes = file.pipe.iter_mut().map(|pipe| &mut pipe.slot);
    let boards = file.board.iter_mut().map(|board| &mut board.slot);
    for slot in pipes.chain(boards) {
        if let Some(name) = build.placed_slot(slot) {
            *slot = name.into();
        }
    }
    for part in &mut file.part {
        let Some((kind @ ("graphics" | "board"), slot)) = part.at.split_once('/') else {
            continue;
        };
        if let Some(name) = build.placed_slot(slot) {
            part.at = format!("{kind}/{name}");
        }
    }
}

/// The stores of `build` the machine in `dir` has under neither the name an
/// earlier format gave them nor their own.
fn missing<'a>(dir: &Path, build: &'a Build) -> Vec<&'a crate::describe::Store> {
    let mut missing = crate::stores::missing(dir, build);
    missing.retain(|item| !old_file(dir, item).is_file());
    missing
}

fn old_file(dir: &Path, item: &crate::describe::Store) -> PathBuf {
    dir.join("state").join(format!("{}.raw", item.name))
}

/// Write `file`, and give its stores and serial lines the names a machine of
/// `build` has them by.
fn write(dir: &Path, file: &MachineFile, build: &Build) -> Result<()> {
    let mut file = file.clone();
    let now = |name: &str| renumbered(&build.product, build.nodes as usize, name);
    let lines = file.port.iter_mut().map(|port| &mut port.name);
    for name in lines.chain(&mut file.machine.console) {
        *name = now(name);
        let named = |line: &&crate::describe::SerialLine| {
            line.node == 0 && line.own_name().as_ref() == Some(name)
        };
        if let Some(line) = build.consoles.iter().find(named) {
            *name = line.chardev.clone().unwrap_or_default();
        }
    }
    let mut renamed = vec![];
    for old in &build.stores {
        let own = now(&old.name);
        let item = build.stores.iter().find(|item| item.name == own);
        let to = item.unwrap_or(old).file();
        let from = format!("{}.raw", old.name);
        let has = |file: &str| dir.join("state").join(file).is_file();
        if from != to && has(&from) && (!has(&to) || own != old.name) {
            renamed.push((from, to));
        }
    }
    crate::stores::move_and_write(dir, &file, renamed)
}

/// The initial contents of an InfiniteReality pipe's flash store. Nothing in
/// it depends on the machine, so a fresh file is what create would have made.
const PIPE_FLASH: &str = "kona-flash";

/// Create the stores a current machine lacks that a new file is as good for:
/// an InfiniteReality pipe's flash, which a machine made before the store
/// existed never had, and a PROM the guest cannot write. Returns None when the
/// machine has every one.
fn add_replaceable(
    stores: &dyn StorePreparer,
    dir: &Path,
    machines: &Description,
    file: &mut MachineFile,
    prom: Option<&Path>,
    io_prom: Option<&Path>,
) -> Result<Option<Vec<String>>> {
    let build = &machines.build(&file.machine)?;
    let mut missing = missing(dir, build);
    missing.retain(|item| item.replaceable());
    if missing.is_empty() {
        return Ok(None);
    }
    let proms = (prom, io_prom);
    crate::stores::add(stores, dir, build, &missing, "state.pipe-flash", proms)?;
    if let Some(prom) = prom.filter(|_| missing.iter().any(|item| item.is_prom())) {
        file.firmware = FirmwareRecord::of(build, prom, io_prom);
    }
    Ok(Some(
        missing
            .iter()
            .map(|item| match item.is_prom() {
                true => format!("{}.raw is the PROM the machine starts from", item.name),
                false => format!(
                    "{}.raw holds the flash of that InfiniteReality pipe",
                    item.name
                ),
            })
            .collect(),
    ))
}

/// Store each format 3 graphics value as the pipes it now is.
fn from_format3(
    stores: &dyn StorePreparer,
    dir: &Path,
    machines: &Description,
    text: &str,
    prom: Option<&Path>,
    io_prom: Option<&Path>,
) -> Result<Vec<String>> {
    let (mut file, mut notes) = upgrade_graphics(machines, toml::from_str(text)?)?;
    let build = &machines.build(&file.machine)?;
    crate::graphics::validate(build, &file.pipe)?;
    notes.extend(
        add_replaceable(stores, dir, machines, &mut file, prom, io_prom)?.unwrap_or_default(),
    );
    write(dir, &file, build)?;
    Ok(notes)
}

/// The machine `table` describes, which is in format 4's shape while an
/// upgrade is still working through the earlier formats.
fn file_from_table(table: toml::Table) -> Result<MachineFile> {
    let format = table.get("format").and_then(toml::Value::as_integer);
    let value = toml::Value::Table(table);
    if format == Some(i64::from(crate::FORMAT_WITH_QEMU_TABLE)) {
        return value.try_into::<Format4>()?.try_into();
    }
    value.try_into::<Format5>()?.try_into()
}

/// The hardware as every format before 6 described it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldMachine {
    model: String,
    /// Absent from a machine made before topologies were named.
    topology: Option<String>,
    /// The node board, which a version 2 machine list named apart from the
    /// topology.
    board: Option<String>,
    #[serde(default)]
    population: Vec<u32>,
    nodes: u32,
    cpus_per_node: u32,
    processor: Option<String>,
    memory_per_node: String,
    console: Option<String>,
    rtc: Option<String>,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
}

fn old_machine(table: &toml::Table) -> Result<OldMachine> {
    let machine = table.get("machine").ok_or("no [machine] table")?;
    Ok(machine.clone().try_into()?)
}

impl OldMachine {
    /// The name the last releases have for its topology, and the processor
    /// that was a topology of its own.
    fn topology(&self) -> Result<(&str, Option<&'static str>)> {
        let name = self.topology.as_deref().unwrap_or(&self.model);
        if let Some((_, reason)) = REMOVED.iter().find(|(old, _)| *old == name) {
            return Err(format!("topology '{name}' was removed: {reason}").into());
        }
        let known = vocabulary::get().topology(name).is_some();
        let mut renamed = RENAMED.iter().filter(|rename| !known && rename.old == name);
        let found = renamed.find(|rename| match (rename.board, self.board.as_deref()) {
            (Some(want), Some(have)) => want == have,
            (Some(_), None) => false,
            // The IP53 default: no board stored, or the IP53 board.
            (None, have) => have.is_none_or(|have| have == "ip53"),
        });
        let Some(found) = found else {
            return Ok((name, None));
        };
        if found.processor.is_some() && self.processor.is_some() {
            return Err(format!(
                "topology '{name}' was a clock option of {} and the machine names a processor too",
                found.new
            )
            .into());
        }
        Ok((found.new, found.processor))
    }

    fn known(&self) -> Result<Option<&'static Topology>> {
        Ok(vocabulary::get().topology(self.topology()?.0))
    }

    /// Whether its files under `state/` now have other names.
    fn renames_files(&self) -> bool {
        let known = self.known().ok().flatten();
        let nodes = self.nodes as usize;
        known.is_some_and(|known| {
            let now = |name: &String| renumbered(&known.product, nodes, name);
            let moves = |name: String| now(&name) != name;
            let mut names = (0..nodes.min(1024)).map(|node| format!("node{node}"));
            !known.modules.is_empty() || names.any(moves)
        })
    }

    /// What of its description now has another name.
    fn changes(&self) -> Result<Vec<String>> {
        let mut notes = vec![];
        let name = self.topology.as_deref().unwrap_or(&self.model);
        if let Some(now) = self.known()?.filter(|now| now.product != name) {
            let listed = match now.modules.is_empty() {
                true => "",
                false => ", with its modules listed and its files under state/ named by module",
            };
            notes.push(format!("topology {name} is now {}{listed}", now.product));
        }
        for old in self.inputs.keys() {
            let new = current_input(old)?;
            if new != *old {
                notes.push(format!("input {old} is now {new}"));
            }
        }
        Ok(notes)
    }

    fn current(self) -> Result<Machine> {
        let (name, clock) = self.topology()?;
        let known = vocabulary::get().topology(name);
        let product = known.map_or(name, |known| &known.product).to_string();
        let own = known.and_then(|known| known.processor.as_deref());
        let processor = self.processor.clone();
        let processor = processor.or(clock.or(own).map(str::to_string));
        let population = match self.population.is_empty() {
            true => vec![self.cpus_per_node; self.nodes.min(1024) as usize],
            false => self.population,
        };
        let mut nodes = population;
        let mut modules = known.map_or(vec![], |known| known.modules.clone());
        if !modules.is_empty() {
            let mut boards = std::mem::take(&mut nodes).into_iter();
            for board in modules.iter_mut().flat_map(|module| &mut module.nodes) {
                *board = boards
                    .next()
                    .ok_or("it has fewer node boards than its topology")?;
            }
        }
        let mut inputs = BTreeMap::new();
        for (name, value) in self.inputs {
            let value = match name.as_str() {
                "dip-switches" => current_switches(&value, self.nodes),
                _ => value,
            };
            inputs.insert(current_input(&name)?, value);
        }
        Ok(Machine {
            product,
            nodes,
            modules,
            cables: known.map_or(vec![], |known| known.cables.clone()),
            processor,
            memory_per_node: self.memory_per_node,
            console: self.console,
            rtc: self.rtc,
            inputs,
        })
    }
}

/// A format 5 machine.toml, which held the whole machine.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Format5 {
    #[serde(rename = "format")]
    _format: u32,
    machine: OldMachine,
    identity: Option<Identity>,
    #[serde(default)]
    network: Network,
    #[serde(default)]
    pipe: Vec<Pipe>,
    #[serde(default)]
    drive: Vec<Drive>,
    #[serde(default)]
    share: Vec<Share>,
    #[serde(default)]
    port: Vec<PortBinding>,
    firmware: Option<FirmwareRecord>,
    firstboot: Option<FirstBoot>,
    engine: Format5Engine,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Format5Engine {
    id: String,
    #[serde(default)]
    private: toml::Table,
}

/// A format 4 machine.toml, which kept QEMU's options in `[qemu]`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Format4 {
    #[serde(rename = "format")]
    _format: u32,
    machine: OldMachine,
    identity: Option<Identity>,
    #[serde(default)]
    network: Network,
    #[serde(default)]
    pipe: Vec<Pipe>,
    #[serde(default)]
    drive: Vec<Drive>,
    #[serde(default)]
    share: Vec<Share>,
    #[serde(default)]
    qemu: Format4Qemu,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Format4Qemu {
    #[serde(default, rename = "extra-args")]
    extra_args: Vec<String>,
}

impl TryFrom<Format4> for MachineFile {
    type Error = crate::Error;

    fn try_from(old: Format4) -> Result<Self> {
        Format5 {
            _format: old._format,
            machine: old.machine,
            identity: old.identity,
            network: old.network,
            pipe: old.pipe,
            drive: old.drive,
            share: old.share,
            port: vec![],
            firmware: None,
            firstboot: None,
            engine: Format5Engine {
                id: QEMU_ENGINE.into(),
                private: EngineChoice::qemu(&old.qemu.extra_args).private,
            },
        }
        .try_into()
    }
}

impl TryFrom<Format5> for MachineFile {
    type Error = crate::Error;

    fn try_from(old: Format5) -> Result<Self> {
        let (mut pipe, mut network) = (old.pipe, old.network);
        if old.engine.id == "iris" && pipe.is_empty() {
            pipe.extend(iris_board(&old.machine.model));
        }
        if had_iris_subnet(&old.engine.id, &network.mode, !old.share.is_empty()) {
            network.subnet.get_or_insert_with(|| IRIS_SUBNET.into());
        }
        // The slots of an Origin 200 of two modules were named by module.
        for pipe in &mut pipe {
            if let Some(slot) = pipe.slot.strip_prefix("m0-") {
                pipe.slot = slot.to_owned();
            }
        }
        Ok(Self {
            format: crate::MACHINE_FORMAT,
            machine: old.machine.current()?,
            identity: old.identity,
            network,
            pipe,
            board: vec![],
            drive: old.drive,
            part: vec![],
            share: old.share,
            port: old.port,
            peripheral: vec![],
            number_file: vec![],
            firmware: old.firmware,
            firstboot: old.firstboot,
            engine: EngineChoice {
                id: old.engine.id,
                private: old.engine.private,
                others: Default::default(),
            },
        })
    }
}

/// The network of a machine that ran on the built-in iris up to 0.8.2.
const IRIS_SUBNET: &str = "192.168.0.0/24";

/// Whether the guest had [`IRIS_SUBNET`], whatever its file said. With shares
/// Origami ran the network itself, and used the machine's own.
fn had_iris_subnet(engine: &str, mode: &str, shares: bool) -> bool {
    engine == "iris" && mode == "user" && !shares
}

/// What the upgrade of `file` says about its network.
fn network_note(file: &MachineFile) -> Option<String> {
    let network = &file.network;
    if !had_iris_subnet(&file.engine.id, &network.mode, !file.share.is_empty()) {
        return None;
    }
    let subnet = network.subnet.as_deref()?;
    Some(match subnet {
        IRIS_SUBNET => format!("network {subnet}, which iris has always used, is now in host.toml"),
        _ => format!(
            "the guest's network now has {subnet}, as its file says; iris used {IRIS_SUBNET}"
        ),
    })
}

/// The board an iris machine had while there was no choice, and so no record.
fn iris_board(model: &str) -> Option<Pipe> {
    let (slot, family, product) = match model {
        "indy" | "indigo2" => ("gio-graphics", "newport", "xl24"),
        "octane2" => ("widget-11", "odyssey", "v12"),
        _ => return None,
    };
    Some(Pipe {
        slot: slot.into(),
        family: family.into(),
        product: product.into(),
        settings: Default::default(),
    })
}

/// `dip-switches` without the two second names that the machine description
/// dropped. `pod` was the POD mode that fits the number of nodes.
fn current_switches(value: &str, nodes: u32) -> String {
    let pod = if nodes > 1 { "global-pod" } else { "local-pod" };
    let current = |name: &str| match name {
        "pod" => pod.to_string(),
        "skip-prom-diags" => "no-diag".to_string(),
        name => name.to_string(),
    };
    value.split(',').map(current).collect::<Vec<_>>().join(",")
}

/// Refuse a machine.toml that needs `origami config upgrade` before it can be read.
pub(crate) fn check_readable(text: &str, dir: &Path) -> Result<()> {
    let path = dir.join(crate::files::MACHINE);
    let (path, dir) = (path.display(), dir.display());
    // Format 1 has sections the current format refuses, so check it first.
    let release = match format(text) {
        Some(1) => Some("0.1"),
        Some(2) => Some("0.2"),
        Some(3) => Some("0.3"),
        _ => None,
    };
    if let Some(release) = release {
        return Err(Kinded::new(
            Kind::NeedsUpgrade,
            format!("{path} is from Origami {release}; upgrade it once with origami config upgrade -m {dir}"),
        )
        .into());
    }
    let Ok(table) = toml::from_str::<toml::Table>(text) else {
        return Ok(());
    };
    // A machine made against the version 2 machine list stored a node board,
    // which version 3 folds into the topology name.
    if table.get("machine").and_then(|m| m.get("board")).is_some() {
        return Err(Kinded::new(
            Kind::NeedsUpgrade,
            format!(
                "{path} stores a node board, which the machine list no longer takes apart from the \
                 topology; upgrade it once with origami config upgrade -m {dir}"
            ),
        )
        .into());
    }
    if let Some(machine) = old_machine(&table).ok().filter(OldMachine::renames_files) {
        return Err(Kinded::new(
            Kind::NeedsUpgrade,
            format!(
                "{path} says {}, and the files of such a machine now have other names; upgrade \
                 it once with origami config upgrade -m {dir}",
                machine.topology.unwrap_or(machine.model)
            ),
        )
        .into());
    }
    Ok(())
}

/// A topology the description renamed. `board` is the node board a version 2
/// machine stored beside the old name: None matches a machine that stored
/// none or the topology's IP53 default, which is how 0.5.1 and every version 2
/// machine on the default board look. `processor` is the module a clock
/// topology became an option for.
struct Rename {
    old: &'static str,
    board: Option<&'static str>,
    new: &'static str,
    processor: Option<&'static str>,
}

const fn rename(old: &'static str, board: Option<&'static str>, new: &'static str) -> Rename {
    Rename {
        old,
        board,
        new,
        processor: None,
    }
}

const fn clock(old: &'static str, new: &'static str, processor: &'static str) -> Rename {
    Rename {
        old,
        board: None,
        new,
        processor: Some(processor),
    }
}

/// Topologies the description renamed before their names were released. Version 3 gives each node board its own
/// topology, so a name that several boards fit is matched by the board the
/// machine stored, the IP53 one where it stored none.
const RENAMED: &[Rename] = &[
    rename("fuel-vpro", None, "fuel"),
    rename("tezro-rack-base", None, "tezro-rack-ip53"),
    rename(
        "tezro-deskside-700mhz-4mib-serial-trial",
        None,
        "tezro-ip53",
    ),
    rename("tezro-tower-multi", None, "tezro-ip53"),
    rename("tezro-tower-one", None, "tezro-one-processor"),
    rename("tezro-tower-multi-ip59", None, "tezro-ip59"),
    rename("tezro", Some("ip59"), "tezro-ip59"),
    rename("tezro", None, "tezro-ip53"),
    rename("tezro-rack", Some("ip59"), "tezro-rack-ip59"),
    rename("tezro-rack", None, "tezro-rack-ip53"),
    rename("onyx350-compat", None, "onyx350-ip53"),
    rename("onyx350", Some("ip59"), "onyx350-ip59"),
    rename("onyx350", None, "onyx350-ip53"),
    rename("origin350", Some("ip59"), "origin350-ip59"),
    rename("origin350", None, "origin350-ip53"),
    rename("origin3900", Some("ip59"), "origin3900-ip59"),
    rename("origin3900", None, "origin3900-ip53"),
    rename("onyx4-host-ip59", None, "onyx4"),
    rename("onyx4-host", Some("ip59"), "onyx4"),
    rename("onyx4-host", None, "onyx4"),
    clock("onyx3000-r14000-500mhz", "onyx3000", "r14000-500mhz-8mb"),
    clock("onyx3000-r14000-600mhz", "onyx3000", "r14000-600mhz-8mb"),
    clock("onyx3000-r16000", "onyx3000", "r16000-800mhz-8mb"),
    clock(
        "origin3200-r14000-500mhz",
        "origin3200",
        "r14000-500mhz-8mb",
    ),
    clock(
        "origin3200-r14000-600mhz",
        "origin3200",
        "r14000-600mhz-8mb",
    ),
    clock("origin3200-r16000", "origin3200", "r16000-800mhz-8mb"),
    clock(
        "origin3400-r14000-500mhz",
        "origin3400",
        "r14000-500mhz-8mb",
    ),
    clock(
        "origin3400-r14000-600mhz",
        "origin3400",
        "r14000-600mhz-8mb",
    ),
    clock("origin3400-r16000", "origin3400", "r16000-800mhz-8mb"),
    rename(
        "origin300-numalink-pci-expansion-experiment",
        None,
        "origin300-numalink-pci-expansion",
    ),
    rename(
        "origin300-pci-expansion-configuration-storage-experiment",
        None,
        "origin300-pci-expansion",
    ),
    rename(
        "origin300-pci-expansion-experiment",
        None,
        "origin300-pci-expansion",
    ),
    rename(
        "origin300-pci-expansion-pending-register-experiment",
        None,
        "origin300-pci-expansion",
    ),
    rename(
        "origin300-pci-expansion-unconnected-uart-experiment",
        None,
        "origin300-pci-expansion",
    ),
];

/// Topologies removed with nothing in their place, and why.
const REMOVED: &[(&str, &str)] = &[
    (
        "origin300-v12-direct",
        "a VPro V12 on an Origin 300 cable port is hardware SGI never built",
    ),
    (
        "origin300-vbrick",
        "an Origin 300 cabled to a V-brick was never an SGI configuration",
    ),
    (
        "onyx4-host-serial-compat",
        "the Onyx 4 host is now the onyx4 topology, which has only the IP59 node board, \
         and moving a machine built on IP53 to another node board would change the board \
         serial its PROM ties its NVRAM to; create a new machine",
    ),
    (
        "tezro-tower-one-ip59",
        "the one-processor IP59 Tezro tower was removed; the one-processor Tezro is \
         the IP53 board, tezro-one-processor",
    ),
];

/// The settings the description renamed. A version 2 machine list named a CPU
/// property by its part, `r14000-prid`; version 3 has one `prid` for the
/// configuration's part.
fn current_input(name: &str) -> Result<String> {
    let removed = [
        (
            "baseio-preset",
            "the base I/O board is a board product of the machine list",
        ),
        (
            "r12000-reset-mode",
            "the CPU reset mode is no longer a setting",
        ),
        (
            "r16000-reset-mode",
            "the CPU reset mode is no longer a setting",
        ),
        (
            "r12000-scache-block-words",
            "the secondary cache comes from the processor module",
        ),
        (
            "r12000-scache-bytes",
            "the secondary cache comes from the processor module",
        ),
        (
            "r16000-scache-bytes",
            "the secondary cache comes from the processor module",
        ),
        (
            "r16000-experimental",
            "the experimental R16000 mode was removed",
        ),
    ];
    if let Some((_, reason)) = removed.iter().find(|(old, _)| *old == name) {
        return Err(format!(
            "the input {name} was removed from the machine list: {reason}; delete it from \
             [machine.inputs]"
        )
        .into());
    }
    // `r14000-prid` is `prid` and `r12000-fpu-id` is `fpu-id`.
    let unpart = name.split_once('-').and_then(|(part, rest)| {
        let digits = part.strip_prefix('r')?;
        let numbered = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
        (numbered && matches!(rest, "prid" | "fpu-id")).then_some(rest)
    });
    Ok(unpart.unwrap_or(name).to_string())
}

/// The machine in `table`, of a format that names its graphics with one word,
/// and what changes for the guest.
fn upgrade_graphics(
    machines: &Description,
    mut table: toml::Table,
) -> Result<(MachineFile, Vec<String>)> {
    let machine = table.get_mut("machine").and_then(toml::Value::as_table_mut);
    let graphics = match machine.ok_or("no [machine] table")?.remove("graphics") {
        Some(value) => value
            .as_str()
            .ok_or("graphics is not a string")?
            .to_string(),
        None => "none".into(),
    };
    let old = old_machine(&table)?;
    let mut notes = old.changes()?;
    let format = i64::from(crate::FORMAT_WITH_QEMU_TABLE);
    table.insert("format".into(), format.into());
    let mut file = file_from_table(table)?;
    let build = machines.build(&file.machine)?;
    let (pipes, note) = crate::graphics::from_legacy(&build, old.topology()?.0, &graphics)?;
    file.pipe = pipes;
    notes.extend(note.map(String::from));
    Ok((file, notes))
}

/// The current machine file for format 1 `text`, its boot PROM and what
/// changes for the guest.
fn convert(
    dir: &Path,
    machines: &Description,
    text: &str,
) -> Result<(MachineFile, PathBuf, Vec<String>)> {
    let mut table: toml::Table = toml::from_str(text)?;
    let prom = table
        .remove("firmware")
        .and_then(|firmware| Some(resolve(dir, firmware.get("image")?.as_str()?)))
        .ok_or("no firmware image")?;
    // QEMU now builds the identity records and the adapter address from one
    // MAC, so the SPD and IO8 record paths go.
    let network_mac = table
        .get_mut("network")
        .and_then(toml::Value::as_table_mut)
        .and_then(|network| network.remove("mac"));
    let identity_mac = table
        .remove("identity")
        .and_then(|identity| identity.get("mac").cloned());
    if let Some(mac) = identity_mac.or(network_mac) {
        table.insert(
            "identity".into(),
            toml::Table::from_iter([("mac".into(), mac)]).into(),
        );
    }
    // Machines from before topologies named only the model, and Origami
    // 0.1.1 ran them on the topology this picks.
    if let Some(machine) = table
        .get_mut("machine")
        .and_then(toml::Value::as_table_mut)
        .filter(|machine| !machine.contains_key("topology"))
    {
        let model = machine.get("model").and_then(toml::Value::as_str);
        let nodes = machine.get("nodes").and_then(toml::Value::as_integer);
        let topology = match (model, nodes) {
            (Some("origin200"), Some(2)) => "origin200-dual",
            (Some("origin2000"), _) => "origin2000-rack",
            (model, _) => model.ok_or("no machine model")?,
        };
        machine.insert("topology".into(), topology.into());
    }
    // Fuel's board inputs took the QEMU property names.
    if let Some(inputs) = table
        .get_mut("machine")
        .and_then(|machine| machine.get_mut("inputs"))
        .and_then(toml::Value::as_table_mut)
    {
        *inputs = std::mem::take(inputs)
            .into_iter()
            .map(|(key, value)| (key.strip_prefix("fuel-").unwrap_or(&key).into(), value))
            .collect();
    }
    let (file, notes) = upgrade_graphics(machines, table)?;
    Ok((file, prom, notes))
}

/// Where format 1 kept the contents of storage item `name`.
fn old_state(dir: &Path, name: &str) -> Vec<PathBuf> {
    let state = dir.join("state");
    let node = name
        .strip_prefix("node")
        .and_then(|rest| rest.strip_suffix("-flash"))
        .and_then(|node| node.parse::<u32>().ok());
    match (node, name.strip_suffix("-clock")) {
        // Origin 2000 and Onyx2 numbered node flash from 1; Origin 300
        // kept a boot flash file.
        (Some(0), _) => vec![
            state.join("node-proms/node1.bin"),
            state.join("ip35-boot-flash.raw"),
        ],
        (Some(node), _) => vec![state.join(format!("node-proms/node{}.bin", node + 1))],
        (None, Some(nvram)) => vec![state.join(format!("{nvram}.raw.clock"))],
        (None, None) => vec![state.join(format!("{name}.raw"))],
    }
}

fn install(
    dir: &Path,
    machines: &Description,
    file: &MachineFile,
    build: &Build,
    init: &MachineInit<'_>,
) -> Result<()> {
    crate::settings::validate(machines, build, &file.machine.inputs)?;
    let state = dir.join("state");
    // Format 1 kept NVRAM under the name QEMU now uses. Only a file of the
    // item's size can stay; replacing another would lose what it holds.
    for item in &build.stores {
        let target = state.join(item.file());
        if fs::metadata(&target).is_ok_and(|m| m.len() != item.size) {
            return Err(format!(
                "{} is not {} bytes; move it aside to upgrade",
                target.display(),
                item.size
            )
            .into());
        }
    }
    let staging = dir.join("state.format2");
    // Left by an interrupted upgrade.
    let _ = fs::remove_dir_all(&staging);
    let result = (|| -> Result<()> {
        init.stores
            .create_stores(build, init.boot_prom, init.io_prom, &staging)?;
        let mut moves = vec![];
        for item in &build.stores {
            let (fresh, target) = (staging.join(item.file()), state.join(item.file()));
            // A file of another size is not this item's contents.
            match old_state(dir, &item.name)
                .into_iter()
                .find(|old| fs::metadata(old).is_ok_and(|m| m.len() == item.size))
            {
                Some(old) if old == target => continue,
                Some(old) => {
                    fs::copy(old, &fresh)?;
                }
                None => (),
            }
            moves.push((fresh, target));
        }
        fs::create_dir_all(&state)?;
        for (fresh, target) in moves {
            fs::rename(fresh, target)?;
        }
        crate::write_machine(dir, file)
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Up to 0.8.2 the built-in iris ignored the subnet, except with shares.
    #[test]
    fn an_iris_machine_keeps_the_network_its_guest_was_installed_on() {
        let machines = crate::test_machines();
        let share = "[[share]]\nname = \"src\"\npath = \"/src\"\n";
        let named = "[network]\nmode = \"user\"\nsubnet = \"10.42.0.0/24\"\n";
        let offline = "[network]\nmode = \"none\"\n";
        for (engine, more, subnet, note) in [
            ("iris", "", Some(IRIS_SUBNET), "is now in host.toml"),
            ("iris", named, Some("10.42.0.0/24"), "now has 10.42.0.0/24"),
            ("iris", share, None, ""),
            ("iris", offline, None, ""),
            ("qemu", "", None, ""),
        ] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let old = format!(
                "format = 5\n[machine]\nmodel = \"octane2\"\nnodes = 1\ncpus_per_node = 1\n\
                 memory_per_node = \"256MiB\"\n[engine]\nid = \"{engine}\"\n{more}"
            );
            fs::write(dir.join("machine.toml"), old).unwrap();
            let opened = crate::read_machine(dir).unwrap().network;
            assert_eq!(opened.subnet.as_deref(), subnet, "{engine} {more}");
            let stores = crate::test_support::ZeroStores { fail: false };
            let notes = upgrade(&stores, dir, &machines, None, None).unwrap();
            let said = notes.unwrap().join("\n");
            assert!(said.contains(note), "{said}");
            assert_eq!(said.contains("network"), !note.is_empty(), "{said}");
            assert_eq!(crate::read_machine(dir).unwrap().network, opened);
        }
    }

    #[test]
    fn a_large_origin_3900_keeps_what_each_brick_held() {
        let machines = crate::test_machines();
        for (name, bricks) in [("origin3900-12cx", 12), ("origin3900-32cx", 32)] {
            let nodes = bricks * 4;
            let root = tempfile::tempdir().unwrap();
            let (dir, state) = (root.path(), root.path().join("state"));
            fs::create_dir(&state).unwrap();
            let old = format!(
                "format = 5\n[machine]\nmodel = \"origin3900\"\ntopology = \"{name}\"\n\
                 nodes = {nodes}\ncpus_per_node = 4\nmemory_per_node = \"2048MiB\"\n\
                 [[port]]\nname = \"l1_node8\"\nsocket = \"tcp:127.0.0.1:0\"\nprotocol = \"raw\"\n\
                 [engine]\nid = \"qemu\"\n"
            );
            fs::write(dir.join("machine.toml"), old).unwrap();
            let id = format!("origin3900.{nodes}x4").parse().unwrap();
            let build = machines.configuration(&id).unwrap();
            for store in &build.stores {
                let path = state.join(format!("{}.raw", store.name));
                fs::write(&path, &store.name).unwrap();
                let file = fs::File::options().write(true).open(&path).unwrap();
                file.set_len(store.size).unwrap();
            }
            let error = crate::read_machine(dir).unwrap_err().to_string();
            assert!(error.contains("origami config upgrade"), "{error}");

            let stores = crate::test_support::ZeroStores { fail: false };
            let notes = upgrade(&stores, dir, &machines, None, None)
                .unwrap()
                .unwrap();
            assert!(
                notes.last().unwrap().contains("would not find"),
                "{notes:?}"
            );
            // The third brick by text is the eleventh by number.
            for (had, now) in [(4, 4), (8, 40), (15, 47)] {
                let bytes = fs::read(state.join(format!("node{now}-flash.raw"))).unwrap();
                assert!(
                    bytes.starts_with(format!("node{had}-flash\0").as_bytes()),
                    "{had}"
                );
            }
            let file = crate::read_machine(dir).unwrap();
            assert_eq!(file.port[0].name, "l1_node40");
            assert_eq!(file.machine.nodes.len(), nodes);
        }
    }
}
