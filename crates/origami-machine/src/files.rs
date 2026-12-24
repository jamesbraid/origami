//! A machine's two files: `machine.toml` says what it is, `host.toml` how this
//! computer runs it. The rest of Origami sees them joined, as a [`MachineFile`].

use crate::error::{Kind, Kinded};
use crate::model::{EngineChoice, FirmwareRecord, FirstBoot};
use crate::peripherals::{NumberFile, Peripheral};
use crate::{
    graphics, migrate, vocabulary, Build, Cable, Drive, Identity, Machine, MachineFile, Module,
    Network, OptionBoard, Part, PortBinding, Result, Share,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MACHINE: &str = "machine.toml";
pub const HOST: &str = "host.toml";

/// The machine.toml format. Format 6 moved what is about the host and the
/// engine to host.toml; `migrate` reads the earlier ones.
pub const MACHINE_FORMAT: u32 = 6;
pub const HOST_FORMAT: u32 = 1;
/// The formats of one file that are still read as they are. They are written
/// in the current one on the first change or `origami config upgrade`.
pub const FORMAT_WITH_QEMU_TABLE: u32 = 4;
pub const FORMAT_WITH_ENGINE_TABLE: u32 = 5;

/// A machine's file written by a later Origami than this one reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooNew {
    pub found: i64,
    /// The newest format of that file this Origami reads.
    pub reads: u32,
    pub path: Option<PathBuf>,
}

impl std::fmt::Display for TooNew {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{} is ", path.display())?;
        }
        write!(
            f,
            "machine format {}, which this Origami does not read (it reads up to format \
             {}); use a newer Origami",
            self.found, self.reads
        )
    }
}

impl std::error::Error for TooNew {}

/// Refuse `text` of a format above `reads`.
fn check_format(text: &str, reads: u32, path: Option<&Path>) -> Result<()> {
    match migrate::format(text) {
        Some(found) if found > i64::from(reads) => Err(Box::new(TooNew {
            found,
            reads,
            path: path.map(Path::to_path_buf),
        })),
        _ => Ok(()),
    }
}

/// `machine.toml`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    format: u32,
    product: String,
    /// The node boards of a standard machine; one where left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nodes: Option<Nodes>,
    /// The CPUs on each, where `nodes` does not list them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    processors: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    processor: Option<String>,
    memory_per_node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    console: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rtc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<Identity>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    settings: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    module: Vec<Module>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cable: Vec<Cable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    graphics: Vec<Board>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    board: Vec<OptionBoard>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    drive: Vec<DefinedDrive>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    peripheral: Vec<Peripheral>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    part: Vec<Part>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    firmware: Option<FirmwareRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    firstboot: Option<FirstBoot>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Nodes {
    Alike(u32),
    Each(Vec<u32>),
}

impl Definition {
    fn node_boards(&self) -> Result<Vec<u32>> {
        if !self.module.is_empty() {
            let short = self.nodes.is_some() || self.processors.is_some();
            return match short {
                true => Err("a machine that lists modules has its node boards on them, not in nodes and processors".into()),
                false => Ok(vec![]),
            };
        }
        match (&self.nodes, self.processors) {
            (Some(Nodes::Each(boards)), None) if !boards.is_empty() => Ok(boards.clone()),
            (Some(Nodes::Each(_)), None) => Err("nodes lists no node board".into()),
            (Some(Nodes::Each(_)), Some(_)) => {
                Err("nodes lists each board's processors, so processors has no use".into())
            }
            (_, None) => Err("processors does not say how many each node board has".into()),
            (Some(Nodes::Alike(count)), Some(_)) if !(1..=MOST_NODES).contains(count) => {
                Err(format!("nodes must be from 1 to {MOST_NODES}").into())
            }
            (Some(Nodes::Alike(count)), Some(processors)) => Ok(vec![processors; *count as usize]),
            (None, Some(processors)) => Ok(vec![processors]),
        }
    }
}

/// More than any machine SGI sold, to bound what a file can ask for.
const MOST_NODES: u32 = 1024;

/// A graphics board in its slot.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Board {
    slot: String,
    family: String,
    board: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    settings: BTreeMap<String, String>,
}

/// A drive as the guest finds it.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DefinedDrive {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    bus: u32,
    target: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vendor_specific: Option<String>,
}

/// `host.toml`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Host {
    format: u32,
    /// The engine the machine last ran on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    engine: Option<String>,
    /// What each engine's adapter keeps for the machine.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    engines: BTreeMap<String, toml::Table>,
    /// Where the files are that settings name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, String>,
    #[serde(default)]
    network: Network,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    drive: Vec<HostDrive>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    share: Vec<Share>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    port: Vec<PortBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    peripheral: Vec<NumberFile>,
}

impl Default for Host {
    fn default() -> Self {
        Self {
            format: HOST_FORMAT,
            engine: None,
            engines: BTreeMap::new(),
            files: BTreeMap::new(),
            network: Network::default(),
            drive: vec![],
            share: vec![],
            port: vec![],
            peripheral: vec![],
        }
    }
}

/// What a drive of the definition is backed by here.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HostDrive {
    name: String,
    image: String,
    #[serde(default)]
    read_only: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    overlay: bool,
}

/// The text of both files.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Texts {
    pub machine: String,
    /// Empty for a machine no host settings came with.
    #[serde(default)]
    pub host: String,
}

impl Texts {
    pub fn of(file: &MachineFile) -> Result<Self> {
        let (definition, host) = split(file);
        Ok(Self {
            machine: toml::to_string_pretty(&definition)?,
            host: toml::to_string_pretty(&host)?,
        })
    }

    /// The machine the two describe. A machine.toml of an earlier format is
    /// complete by itself.
    pub fn parse(&self) -> Result<MachineFile> {
        check_format(&self.machine, MACHINE_FORMAT, None)?;
        match migrate::format(&self.machine).and_then(|found| u32::try_from(found).ok()) {
            Some(FORMAT_WITH_QEMU_TABLE) => {
                toml::from_str::<migrate::Format4>(&self.machine)?.try_into()
            }
            Some(FORMAT_WITH_ENGINE_TABLE) => {
                toml::from_str::<migrate::Format5>(&self.machine)?.try_into()
            }
            _ => {
                let host = if self.host.is_empty() {
                    Host::default()
                } else {
                    check_format(&self.host, HOST_FORMAT, None)?;
                    toml::from_str(&self.host).map_err(|error| format!("{HOST}: {error}"))?
                };
                join(toml::from_str(&self.machine)?, host)
            }
        }
    }
}

/// Where an engine's table keeps the inputs only it takes, while the machine is
/// on another.
const LEFT_INPUTS: &str = "inputs";

impl MachineFile {
    /// Whether the machine has a screen: a graphics board, or one of its own.
    pub fn has_display(&self) -> bool {
        !self.pipe.is_empty() || crate::vocabulary::get().onboard_display(&self.machine.product)
    }

    /// Run on the engine `id` from now on, with the table and the inputs it had
    /// before. The inputs `left` names stay with the engine the machine was on.
    pub fn switch_engine(&mut self, id: &str, left: &[String]) {
        if self.engine.id == id {
            return;
        }
        let inputs = &mut self.machine.inputs;
        let left = left.iter().filter_map(|name| inputs.remove_entry(name));
        let left: toml::Table = left.map(|(name, value)| (name, value.into())).collect();
        if !left.is_empty() {
            self.engine.private.insert(LEFT_INPUTS.into(), left.into());
        }
        self.engine.switch(id);
        if let Some(toml::Value::Table(kept)) = self.engine.private.remove(LEFT_INPUTS) {
            for (name, value) in kept {
                if let toml::Value::String(value) = value {
                    inputs.entry(name).or_insert(value);
                }
            }
        }
    }

    /// Name the processor `build` fits where the file leaves it to an
    /// engine's default, which another engine need not share.
    pub fn record_processor(&mut self, build: &Build) {
        let id = || vocabulary::get().processor_id(&build.processor.id, &build.product);
        let processor = &mut self.machine.processor;
        processor.get_or_insert_with(|| id().to_owned());
    }

    /// The system serial number, where the machine records one of its own.
    pub fn serial(&self) -> Option<&str> {
        let part = || self.part.iter().find(|part| part.at == "system");
        let identity = self.identity.as_ref();
        identity
            .and_then(|identity| identity.serial.as_deref())
            .or_else(|| part()?.serial.as_deref())
    }

    /// Read `text` as a machine.toml that no host.toml came with.
    pub fn parse(text: &str) -> Result<Self> {
        Texts {
            machine: text.to_owned(),
            host: String::new(),
        }
        .parse()
    }
}

/// The file name in `value`, a path or file URL of any system; all of it
/// where it is neither.
fn base_name(value: &str) -> &str {
    let path = value.strip_prefix("file:").unwrap_or(value);
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(value)
}

fn split(file: &MachineFile) -> (Definition, Host) {
    let machine = &file.machine;
    let (nodes, processors) = match machine.nodes.as_slice() {
        [] => (None, None),
        [first, rest @ ..] if rest.iter().all(|board| board == first) => {
            let count = Some(machine.nodes.len() as u32).filter(|count| *count > 1);
            (count.map(Nodes::Alike), Some(*first))
        }
        boards => (Some(Nodes::Each(boards.to_vec())), None),
    };
    let mut settings = machine.inputs.clone();
    let mut files = BTreeMap::new();
    for (name, value) in &mut settings {
        // Where a captured record lies is this host's affair.
        let base = base_name(value).to_owned();
        if base != *value {
            files.insert(name.clone(), std::mem::replace(value, base));
        }
    }
    let definition = Definition {
        format: MACHINE_FORMAT,
        product: machine.product.clone(),
        nodes,
        processors,
        processor: machine.processor.as_deref().map(|id| {
            // An earlier format may hold the name one engine gave it.
            let names = vocabulary::get();
            names.processor_id(id, &machine.product).to_owned()
        }),
        memory_per_node: machine.memory_per_node.clone(),
        console: machine.console.clone(),
        rtc: machine.rtc.clone(),
        identity: file.identity.clone(),
        settings,
        module: machine.modules.clone(),
        cable: machine.cables.clone(),
        graphics: file
            .pipe
            .iter()
            .map(|pipe| Board {
                slot: pipe.slot.clone(),
                family: pipe.family.clone(),
                board: pipe.product.clone(),
                settings: pipe.settings.clone(),
            })
            .collect(),
        board: file.board.clone(),
        drive: file
            .drive
            .iter()
            .map(|drive| DefinedDrive {
                name: drive.name.clone(),
                kind: drive.kind.clone(),
                bus: drive.bus,
                target: drive.target,
                vendor: drive.vendor.clone(),
                product: drive.product.clone(),
                serial: drive.serial.clone(),
                vendor_specific: drive.vendor_specific.clone(),
            })
            .collect(),
        peripheral: file.peripheral.clone(),
        part: file.part.clone(),
        firmware: file.firmware.clone(),
        firstboot: file.firstboot.clone(),
    };
    let mut engines = file.engine.others.clone();
    if !file.engine.id.is_empty() && !file.engine.private.is_empty() {
        engines.insert(file.engine.id.clone(), file.engine.private.clone());
    }
    let host = Host {
        format: HOST_FORMAT,
        engine: Some(file.engine.id.clone()).filter(|id| !id.is_empty()),
        engines,
        files,
        network: file.network.clone(),
        drive: file
            .drive
            .iter()
            .filter(|drive| !drive.image.is_empty())
            .map(|drive| HostDrive {
                name: drive.name.clone(),
                image: drive.image.clone(),
                read_only: drive.read_only,
                overlay: drive.overlay,
            })
            .collect(),
        share: file.share.clone(),
        port: file.port.clone(),
        peripheral: file.number_file.clone(),
    };
    (definition, host)
}

fn join(definition: Definition, mut host: Host) -> Result<MachineFile> {
    let nodes = definition.node_boards()?;
    let mut inputs = definition.settings;
    for (name, value) in &mut inputs {
        // One edited by hand since names another file.
        let path = host.files.remove(name);
        if let Some(path) = path.filter(|path| base_name(path) == *value) {
            *value = path;
        }
    }
    let drive = definition
        .drive
        .into_iter()
        .map(|drive| {
            let mine = host.drive.iter().position(|other| other.name == drive.name);
            // Taken, so two drives of one name each find their own.
            let backing = mine.map(|index| host.drive.remove(index));
            Drive {
                read_only: backing
                    .as_ref()
                    .map_or(drive.kind == "cdrom", |backing| backing.read_only),
                overlay: backing.as_ref().is_some_and(|backing| backing.overlay),
                image: backing.map_or_else(String::new, |backing| backing.image),
                name: drive.name,
                kind: drive.kind,
                bus: drive.bus,
                target: drive.target,
                vendor: drive.vendor,
                product: drive.product,
                serial: drive.serial,
                vendor_specific: drive.vendor_specific,
            }
        })
        .collect();
    let id = host.engine.unwrap_or_default();
    Ok(MachineFile {
        format: definition.format,
        machine: Machine {
            product: definition.product,
            nodes,
            modules: definition.module,
            cables: definition.cable,
            inputs,
            processor: definition.processor,
            memory_per_node: definition.memory_per_node,
            console: definition.console,
            rtc: definition.rtc,
        },
        identity: definition.identity,
        network: host.network,
        pipe: definition
            .graphics
            .into_iter()
            .map(|board| graphics::Pipe {
                slot: board.slot,
                family: board.family,
                product: board.board,
                settings: board.settings,
            })
            .collect(),
        board: definition.board,
        drive,
        part: definition.part,
        share: host.share,
        port: host.port,
        peripheral: definition.peripheral,
        number_file: host.peripheral,
        firmware: definition.firmware,
        firstboot: definition.firstboot,
        engine: EngineChoice {
            private: host.engines.remove(&id).unwrap_or_default(),
            id,
            others: host.engines,
        },
    })
}

/// Read the machine in `dir`.
pub fn read_machine(dir: &Path) -> Result<MachineFile> {
    let path = dir.join(MACHINE);
    // Taking the lock finishes a change that was cut short.
    if crate::stores::moves_path(dir).exists() {
        let _ = crate::control::try_lock_for_edit(dir);
    }
    let newer = half_published(dir).and_then(|path| fs::read_to_string(path).ok());
    let text = newer.map_or_else(|| fs::read_to_string(&path), Ok);
    let text = text.map_err(|error| {
        Kinded::new(
            Kind::NotFound,
            format!(
                "cannot read {}: {error}. Use a machine directory created with origami create",
                path.display()
            ),
        )
    })?;
    check_format(&text, MACHINE_FORMAT, Some(&path))?;
    migrate::check_readable(&text, dir)?;
    let host_path = dir.join(HOST);
    let host = match fs::read_to_string(&host_path) {
        Ok(host) => {
            check_format(&host, HOST_FORMAT, Some(&host_path))?;
            host
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("cannot read {}: {error}", host_path.display()).into()),
    };
    let texts = Texts {
        machine: text,
        host,
    };
    texts.parse().map_err(|error| {
        format!("invalid machine configuration {}: {error}", path.display()).into()
    })
}

/// A machine's new files, beside the ones they replace and removed unless
/// published. The caller holds the machine's edit lock.
pub struct Staged {
    dir: PathBuf,
}

/// What a staged file is called until it is published.
pub(crate) fn staged(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.new"))
}

/// The machine.toml of a write that stopped after its host.toml went in place.
fn half_published(dir: &Path) -> Option<PathBuf> {
    let machine = staged(dir, MACHINE);
    (machine.is_file() && !staged(dir, HOST).exists()).then_some(machine)
}

/// Finish a write that stopped between its two files, and clear one that
/// stopped earlier.
pub fn settle(dir: &Path) -> Result<()> {
    if let Some(machine) = half_published(dir) {
        fs::rename(machine, dir.join(MACHINE))?;
    }
    crate::stores::settle(dir)?;
    clear_staged(dir);
    Ok(())
}

/// Remove the staged files, machine.toml first: alone it would be read.
fn clear_staged(dir: &Path) {
    for name in [MACHINE, HOST] {
        let _ = fs::remove_file(staged(dir, name));
    }
}

impl Staged {
    pub fn new(dir: &Path, file: &MachineFile) -> Result<Self> {
        let texts = Texts::of(file)?;
        settle(dir)?;
        let new = Self { dir: dir.into() };
        for (name, text) in [(HOST, &texts.host), (MACHINE, &texts.machine)] {
            let mut file = fs::File::create(staged(dir, name))?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        Ok(new)
    }

    /// Put the files in place, host.toml first: from then on the staged
    /// machine.toml is the one read. An earlier format's file is kept.
    pub fn publish(self) -> Result<()> {
        let old_host = fs::read(self.dir.join(HOST)).ok();
        let kept = keep_older_format(&self.dir)?;
        for name in [HOST, MACHINE] {
            if let Err(error) = fs::rename(staged(&self.dir, name), self.dir.join(name)) {
                if let Some(copy) = &kept {
                    let _ = fs::remove_file(copy);
                }
                if name == MACHINE {
                    self.put_back(old_host)?;
                }
                return Err(error.into());
            }
            crate::stores::step();
        }
        #[cfg(unix)]
        fs::File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    /// Give up on the new machine.toml, with the host.toml it had before.
    fn put_back(&self, old_host: Option<Vec<u8>>) -> Result<()> {
        let host = self.dir.join(HOST);
        let Some(old) = old_host else {
            clear_staged(&self.dir);
            return Ok(fs::remove_file(host)?);
        };
        fs::write(staged(&self.dir, HOST), old)?;
        let _ = fs::remove_file(staged(&self.dir, MACHINE));
        Ok(fs::rename(staged(&self.dir, HOST), host)?)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        clear_staged(&self.dir);
    }
}

/// Replace the files of the machine in `dir`. On failure the old ones stay.
pub fn write_machine(dir: &Path, file: &MachineFile) -> Result<()> {
    Staged::new(dir, file)?.publish()
}

/// Keep an earlier format's machine.toml, for a release that reads only that.
/// Returns the copy's path.
fn keep_older_format(dir: &Path) -> Result<Option<PathBuf>> {
    let Ok(text) = fs::read_to_string(dir.join(MACHINE)) else {
        return Ok(None);
    };
    let Some(old) = migrate::format(&text).filter(|f| (1..i64::from(MACHINE_FORMAT)).contains(f))
    else {
        return Ok(None);
    };
    let name = format!("{MACHINE}.format{old}");
    let mut new = fs::File::create(staged(dir, &name))?;
    new.write_all(text.as_bytes())?;
    new.sync_all()?;
    let copy = dir.join(&name);
    fs::rename(staged(dir, &name), &copy)?;
    Ok(Some(copy))
}

/// Both files as they are on disk, to put back after a change that failed.
pub struct Saved {
    machine: Option<String>,
    host: Option<String>,
}

impl Saved {
    pub fn of(dir: &Path) -> Self {
        let _ = settle(dir);
        let read = |name| fs::read_to_string(dir.join(name)).ok();
        Self {
            machine: read(MACHINE),
            host: read(HOST),
        }
    }

    pub fn restore(self, dir: &Path) {
        for (name, text) in [(HOST, self.host), (MACHINE, self.machine)] {
            let _ = match text {
                Some(text) => fs::write(dir.join(name), text),
                None => fs::remove_file(dir.join(name)),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN200: &str = "[machine]\nmodel = \"origin200\"\ntopology = \"origin200\"\npopulation = [1]\nnodes = 1\ncpus_per_node = 1\n\
                             memory_per_node = \"256MiB\"\n";
    const DEFINITION: &str = "format = 6\nproduct = \"origin200\"\nprocessors = 2\n\
                              memory_per_node = \"512MiB\"\n";

    fn parse(machine: &str, host: &str) -> Result<MachineFile> {
        Texts {
            machine: machine.into(),
            host: host.into(),
        }
        .parse()
    }

    /// Each earlier fixture reads as the current pair beside it, which writes
    /// back byte for byte.
    #[test]
    fn machine_fixtures_convert_and_round_trip() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/machines");
        let update = std::env::var_os("ORIGAMI_UPDATE_SNAPSHOT").is_some();
        let read = |name: String| fs::read_to_string(dir.join(name)).unwrap();
        for (old, name) in [
            (5, "origin200"),
            (4, "origin200"),
            (5, "octane2-everything"),
            (4, "octane2-everything"),
            (5, "firmware"),
        ] {
            let file = MachineFile::parse(&read(format!("format{old}-{name}.toml"))).unwrap();
            let new = Texts::of(&file).unwrap();
            let (machine, host) = (format!("format6-{name}.toml"), format!("host-{name}.toml"));
            if update {
                fs::write(dir.join(&machine), &new.machine).unwrap();
                fs::write(dir.join(&host), &new.host).unwrap();
            }
            let saved = Texts {
                machine: read(machine),
                host: read(host),
            };
            assert_eq!(new, saved, "{name}");
            assert_eq!(saved.parse().unwrap(), file, "{name}");
        }
    }

    #[test]
    fn parts_boards_and_every_engines_table_round_trip() {
        let machine = format!(
            "{DEFINITION}[[board]]\nslot = \"pci1\"\nboard = \"030-1457\"\n\
             [[part]]\nat = \"processor/0\"\nrevision = \"C\"\nserial = \"KAA123\"\n"
        );
        let host = "format = 1\nengine = \"iris\"\n[engines.iris]\na = 1\n\
                    [engines.qemu]\nextra-args = [\"-S\"]\n";
        let file = parse(&machine, host).unwrap();
        assert_eq!(file.board[0].board, "030-1457");
        assert_eq!(file.part[0].serial.as_deref(), Some("KAA123"));
        assert_eq!(file.engine.id, "iris");
        assert!(file.engine.private.contains_key("a") && file.engine.others.contains_key("qemu"));
        assert_eq!(Texts::of(&file).unwrap().parse().unwrap(), file);
    }

    #[test]
    fn the_definition_names_no_engine_and_nothing_of_the_host() {
        let file = MachineFile::parse(&format!(
            "format = 5\n{ORIGIN200}[machine.inputs]\nled-log = \"/home/me/leds.bin\"\n\
             [network]\nmode = \"private\"\nendpoint = \"tcp:127.0.0.1:49173\"\n\
             [[drive]]\nname = \"system\"\ntype = \"disk\"\nbus = 0\ntarget = 1\n\
             image = \"/home/me/a.chd\"\noverlay = true\n\
             [[share]]\nname = \"src\"\npath = \"/home/me/src\"\n\
             [[port]]\nname = \"b\"\nsocket = \"tcp:127.0.0.1:1\"\n\
             [engine]\nid = \"qemu\"\n[engine.private]\nextra-args = [\"-S\"]\n"
        ))
        .unwrap();
        let texts = Texts::of(&file).unwrap();
        for word in [
            "qemu", "iris", "engine", "/", "127", "image", "overlay", "network",
        ] {
            assert!(!texts.machine.contains(word), "{word}: {}", texts.machine);
        }
        assert!(texts.machine.contains("led-log = \"leds.bin\""));
        assert_eq!(texts.parse().unwrap(), file);
    }

    #[test]
    fn a_setting_keeps_only_the_name_of_its_file() {
        for path in [
            "/home/me/leds.bin",
            "../me/leds.bin",
            "~/leds.bin",
            "file:/home/me/leds.bin",
            "file:leds.bin",
            "C:\\Users\\me\\leds.bin",
        ] {
            let mut file = parse(DEFINITION, "").unwrap();
            let inputs = &mut file.machine.inputs;
            inputs.insert("led-log".into(), path.into());
            let mut texts = Texts::of(&file).unwrap();
            assert!(texts.machine.contains("led-log = \"leds.bin\""), "{path}");
            assert_eq!(texts.parse().unwrap(), file, "{path}");
            // Edited by hand, it is another file than the one host.toml has.
            texts.machine = texts.machine.replace("leds.bin", "new.bin");
            let edited = texts.parse().unwrap().machine.inputs;
            assert_eq!(edited["led-log"], "new.bin");
        }
    }

    /// A detach that stops between the two files, or fails there.
    #[test]
    fn a_write_of_both_files_finishes_or_never_was() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let drive = "[[drive]]\nname = \"system\"\ntype = \"disk\"\nbus = 0\ntarget = 1\n";
        let host = "format = 1\n[[drive]]\nname = \"system\"\nimage = \"/a.raw\"\n";
        let attached = parse(&format!("{DEFINITION}{drive}"), host).unwrap();
        write_machine(dir, &attached).unwrap();
        let mut detached = attached.clone();
        detached.drive.clear();

        let staged = Staged::new(dir, &detached).unwrap();
        fs::remove_file(dir.join("machine.toml.new")).unwrap();
        assert!(staged.publish().is_err());
        assert_eq!(read_machine(dir).unwrap(), attached);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);

        let stopped = Staged::new(dir, &detached).unwrap();
        fs::rename(dir.join("host.toml.new"), dir.join(HOST)).unwrap();
        std::mem::forget(stopped);
        assert_eq!(read_machine(dir).unwrap(), detached);
        drop(Staged::new(dir, &attached).unwrap());
        assert_eq!(read_machine(dir).unwrap(), detached);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    }

    #[test]
    fn the_definition_names_a_processor_as_the_vocabulary_does() {
        for (stored, saved) in [
            ("cpu0", "r12000-360mhz-2mb"),
            ("r10000-195mhz", "r10000-195mhz-1mb"),
            ("r12000-360mhz-2mb", "r12000-360mhz-2mb"),
            ("r99", "r99"),
        ] {
            let old = format!(
                "format = 5\n{}[engine]\nid = \"qemu\"\n",
                ORIGIN200.replace("origin200", "octane2").replace(
                    "population",
                    &format!("processor = \"{stored}\"\npopulation")
                )
            );
            let texts = Texts::of(&MachineFile::parse(&old).unwrap()).unwrap();
            let again = texts.parse().unwrap();
            assert_eq!(again.machine.processor.as_deref(), Some(saved));
        }
    }

    #[test]
    fn a_definition_alone_is_a_machine_yet_to_run_here() {
        let file = parse(
            &format!(
                "{DEFINITION}[[drive]]\nname = \"system\"\ntype = \"disk\"\nbus = 0\ntarget = 1\n"
            ),
            // Of a drive the machine no longer has.
            "format = 1\n[[drive]]\nname = \"other\"\nimage = \"a.raw\"\n",
        )
        .unwrap();
        assert_eq!(file.engine, EngineChoice::default());
        assert_eq!(file.network, Network::default());
        assert_eq!(file.machine.nodes, [2]);
        assert_eq!((file.drive.len(), file.drive[0].image.as_str()), (1, ""));
        assert_eq!(
            crate::missing_image(&file.drive[0]),
            "no image on this host for drive system. Attach one with origami drive attach FILE \
             --type disk --target 1"
        );
    }

    #[test]
    fn a_write_replaces_both_files_and_keeps_the_older_format() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let old = format!("format = 5\n{ORIGIN200}[engine]\nid = \"iris\"\n");
        fs::write(dir.join(MACHINE), &old).unwrap();
        // Left by a write that stopped between the two files: not read.
        fs::write(dir.join(HOST), "format = 1\nengine = \"qemu\"\n").unwrap();
        let file = read_machine(dir).unwrap();
        assert_eq!(file.engine.id, "iris");
        drop(Staged::new(dir, &file).unwrap());
        assert_eq!(fs::read_to_string(dir.join(MACHINE)).unwrap(), old);
        write_machine(dir, &file).unwrap();
        assert_eq!(read_machine(dir).unwrap(), file);
        let kept = fs::read_to_string(dir.join("machine.toml.format5")).unwrap();
        assert_eq!(kept, old);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
    }

    #[test]
    fn the_second_names_of_two_dip_switches_read_as_the_first() {
        let read = |nodes: u32| {
            let text = format!(
                "format = 5\n{ORIGIN200}[machine.inputs]\ndip-switches = \
                 \"pod,skip-prom-diags,verbose\"\n[engine]\nid = \"qemu\"\n"
            );
            let text = text.replace("nodes = 1", &format!("nodes = {nodes}"));
            MachineFile::parse(&text).unwrap().machine.inputs["dip-switches"].clone()
        };
        assert_eq!(read(1), "local-pod,no-diag,verbose");
        assert_eq!(read(2), "global-pod,no-diag,verbose");
    }

    #[test]
    fn a_newer_format_of_either_file_is_too_new_to_read() {
        let error = MachineFile::parse("format = 7\n[future]\nx = 1\n").unwrap_err();
        assert_eq!(error.downcast_ref::<TooNew>().unwrap().found, 7);
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        fs::write(dir.join(MACHINE), DEFINITION).unwrap();
        fs::write(dir.join(HOST), "format = 2\n").unwrap();
        for (name, reads) in [(HOST, HOST_FORMAT), (MACHINE, MACHINE_FORMAT)] {
            fs::write(dir.join(name), "format = 99\n").unwrap();
            let error = read_machine(dir).unwrap_err();
            let too_new = error.downcast_ref::<TooNew>().unwrap();
            assert_eq!(too_new.reads, reads);
            assert_eq!(too_new.path, Some(dir.join(name)));
            assert!(error.to_string().contains("use a newer Origami"), "{error}");
        }
    }
}
