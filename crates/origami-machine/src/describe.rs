//! What an engine can build, in its own names, and the one machine a launch
//! reads: a [`Build`], computed from a [`Description`] when needed, never stored.

use crate::{graphics, profiles, settings, vocabulary, Machine, MachineFile, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Everything one engine can build.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Description {
    /// The id of the engine that gave it.
    #[serde(default)]
    pub engine: String,
    pub topologies: Vec<Topology>,
    /// What each property a topology lists is, written once.
    #[serde(default)]
    pub properties: Vec<settings::Definition>,
    /// The settings of the machine's own identity it takes on every topology
    /// without listing them, such as `serial`.
    #[serde(default)]
    pub identity: Vec<String>,
    /// The engine's programs that are not installed. Each builds machines of
    /// its own, which are then not in this description.
    #[serde(default)]
    pub absent_programs: Vec<String>,
}

/// One arrangement of node boards and slots, with its choices.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Topology {
    pub name: String,
    /// The engine's machine type that builds it, such as QEMU's `-M`.
    #[serde(default)]
    pub machine: String,
    /// The engine program that has it, for an engine of several.
    #[serde(default)]
    pub target: String,
    /// Whether the machine type builds it when none is named.
    #[serde(default)]
    pub default: bool,
    /// Whether a configuration id leaves out the default processor, though
    /// there is a choice.
    #[serde(default)]
    pub plain_id: bool,
    #[serde(default)]
    pub description: String,
    /// The CPUs on each node board, for each population it takes; the default
    /// first.
    pub populations: Vec<Vec<u32>>,
    pub processors: Vec<ProcessorOption>,
    #[serde(default)]
    pub stores: Vec<Store>,
    #[serde(default)]
    pub firmware: Vec<Firmware>,
    /// The graphics pipes it takes; absent where it has no graphics slot.
    #[serde(default)]
    pub graphics: Option<graphics::Graphics>,
    #[serde(default)]
    pub scsi_buses: Vec<ScsiBus>,
    /// The slots that take option boards other than graphics.
    #[serde(default)]
    pub board_slots: Vec<BoardSlot>,
    #[serde(default)]
    pub networks: Vec<NetworkAdapter>,
    #[serde(default)]
    pub serial_lines: Vec<SerialLine>,
    #[serde(default)]
    pub properties: Vec<settings::PropertyUse>,
    #[serde(default)]
    pub property_groups: Vec<settings::Group>,
    /// Whether the keyboard and mouse are on USB alone, so a launch has to
    /// attach them.
    #[serde(default)]
    pub usb_input: bool,
    /// What the guest's host id derives from: `text`, `module`, `address`
    /// or `o2`.
    #[serde(default)]
    pub hostid_source: String,
    #[serde(default)]
    pub clock: Option<Clock>,
    /// Whether its stores hold the machine's state in a layout of this
    /// engine's own, which no other engine reads.
    #[serde(default)]
    pub own_state: bool,
    /// What only one engine's adapter reads, keyed by engine id.
    #[serde(default)]
    pub engine: BTreeMap<String, serde_json::Value>,
}

/// A processor module a topology takes.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ProcessorOption {
    pub id: String,
    #[serde(default)]
    pub default: bool,
    /// The part, such as `R10000`; QEMU's `-cpu`.
    pub cpu_type: String,
    pub clock_hz: u64,
    pub cache_mib: u32,
    /// The populations it comes in, where that is fewer than the topology's.
    #[serde(default)]
    pub populations: Option<Vec<Vec<u32>>>,
    pub memory: Memory,
    /// Properties whose default depends on the module, in place of the
    /// topology's of the same name.
    #[serde(default)]
    pub properties: Vec<settings::PropertyUse>,
}

/// The memory each node takes, in MiB.
#[derive(Clone, Debug, Deserialize)]
pub struct Memory {
    #[serde(rename = "accepted-mib")]
    pub accepted: Vec<u32>,
    #[serde(rename = "default-mib")]
    pub default: u32,
}

/// One store of a machine, named as its file under `state/`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Store {
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub read_only: bool,
    pub initial: String,
    #[serde(default)]
    pub min_nodes: Option<u32>,
    /// How the engine is given the file where that is not the usual way,
    /// which only its adapter reads.
    #[serde(default)]
    pub bind: Option<serde_json::Value>,
}

impl Store {
    /// Whether a new file is as good as the one that was there: a pipe's flash
    /// starts empty, and a PROM the guest cannot write is the image itself.
    pub fn replaceable(&self) -> bool {
        self.initial == "kona-flash" || self.is_prom()
    }

    /// Whether it is the boot PROM image itself, which the guest cannot write.
    pub fn is_prom(&self) -> bool {
        self.read_only && self.initial == "boot-prom"
    }
}

/// A firmware image the machine's stores are made from.
#[derive(Clone, Debug, Deserialize)]
pub struct Firmware {
    /// `boot-prom` or `io-prom`.
    pub name: String,
    pub kind: String,
    /// The image's exact size, where the engine gives it.
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub required: bool,
    /// The machine property that names the image, for a machine started with
    /// one.
    #[serde(default)]
    pub property: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ScsiBus {
    pub bus: String,
    pub targets: Vec<u32>,
    /// The bus's kind, such as `fc-loop` for a Fibre Channel private loop.
    #[serde(rename = "type", default)]
    pub kind: String,
    /// The block size a CD-ROM here must have for the PROM to read it.
    #[serde(default)]
    pub cdrom_block_size: Option<u32>,
    #[serde(default)]
    pub min_nodes: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct BoardSlot {
    pub name: String,
    /// The board that is there when none is named.
    #[serde(default)]
    pub default: Option<String>,
    /// The `-device` properties that put a board here.
    #[serde(default)]
    pub placement: Vec<graphics::Property>,
    #[serde(default)]
    pub min_nodes: Option<u32>,
    #[serde(default)]
    pub products: Vec<BoardProduct>,
}

/// A board a slot takes, by the engine's name for it.
#[derive(Clone, Debug, Deserialize)]
pub struct BoardProduct {
    pub product: String,
    /// Its `-device` type; absent for a board that is part of the machine and
    /// chosen by the machine's own properties.
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub properties: Vec<graphics::Property>,
}

/// An onboard Ethernet.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct NetworkAdapter {
    /// The chip, such as `bcm5701-ethernet`.
    pub kind: String,
    /// The guest's name for it, such as `tg0`.
    #[serde(default)]
    pub interface: Option<String>,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub mac: Option<AdapterMac>,
    /// The engine's model name that binds it, and the option of that model
    /// that takes its address.
    #[serde(default)]
    pub nic_model: Option<String>,
    #[serde(default)]
    pub nic_mac_option: Option<String>,
    #[serde(default)]
    pub min_nodes: Option<u32>,
}

impl NetworkAdapter {
    /// The chip's name for people: `bcm5701-ethernet` is BCM5701.
    pub fn chip(&self) -> String {
        self.kind
            .strip_suffix("-ethernet")
            .unwrap_or(&self.kind)
            .to_ascii_uppercase()
    }
}

/// Where an onboard Ethernet's address comes from.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct AdapterMac {
    /// True when it follows the machine's identity address; false when the
    /// adapter takes an address of its own.
    #[serde(default)]
    pub derived: bool,
    /// What this NIC's address adds to the identity address, when `derived`.
    #[serde(default)]
    pub offset: u32,
    /// This NIC's address when the identity address is not set.
    #[serde(default)]
    pub default_address: Option<String>,
    /// The prefix the PROM needs on this NIC's address.
    #[serde(default)]
    pub required_prefix: Option<String>,
    /// The machine property that sets the identity address.
    #[serde(default)]
    pub machine_property: Option<String>,
    /// The first three bytes of the address an emu-id gives, on a machine
    /// that takes no identity of its own: the NIC is given the address.
    #[serde(default)]
    pub emu_id_prefix: Option<String>,
}

/// A serial line the machine offers.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SerialLine {
    pub kind: String,
    pub node: u32,
    /// The name a console choice uses, such as `ioc3_a`; absent for a line
    /// that takes no choice.
    #[serde(default)]
    pub chardev: Option<String>,
    /// Its place in the order a launch binds serial lines; absent for a line
    /// bound some other way.
    #[serde(default)]
    pub serial: Option<u32>,
    #[serde(default)]
    pub min_nodes: Option<u32>,
}

/// The guest-time choices of a machine. Only the defaults matter to a
/// launch.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Clock {
    /// The `-icount` shift the machine starts with; absent for a machine
    /// that runs without instruction counting.
    #[serde(default)]
    pub default_icount_shift: Option<u32>,
    /// The `-rtc clock=` that goes with instruction counting.
    #[serde(default)]
    pub default_rtc: Option<String>,
    /// The shifts a launch may ask for.
    #[serde(default)]
    pub icount_shifts: Option<Vec<u32>>,
    /// Whether a launch may run without counting.
    #[serde(default)]
    pub icount_off: Option<bool>,
    /// The boolean setting a launch without counting turns on.
    #[serde(default)]
    pub icount_off_setting: Option<String>,
    /// Whether the counted clock is paced to the host (`align=on,sleep=on`).
    #[serde(default)]
    pub default_icount_sleep: bool,
}

/// The processor every CPU of a build is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Processor {
    pub id: String,
    pub part: String,
    pub clock_hz: u64,
    pub cache_mib: u32,
}

impl std::fmt::Display for Processor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} MHz {}, {} MB secondary cache",
            self.clock_hz / 1_000_000,
            self.part,
            self.cache_mib
        )
    }
}

/// One machine resolved against a description.
#[derive(Clone, Debug)]
pub struct Build {
    pub id: ConfigurationId,
    pub product: String,
    pub topology: String,
    /// The engine's machine type and program; see [`Topology`].
    pub machine: String,
    pub target: String,
    pub nodes: u32,
    /// The CPUs in all.
    pub cpus: u32,
    pub cpus_per_node: Vec<u32>,
    pub hostid_source: String,
    pub processor: Processor,
    /// Whether the processor module is another than the topology's default,
    /// which a machine then stores.
    pub selects_processor: bool,
    pub memory: Memory,
    pub stores: Vec<Store>,
    pub firmware: Vec<Firmware>,
    pub scsi_buses: Vec<ScsiBus>,
    /// The settings a launch may give with `--set`.
    pub settings: Vec<settings::PropertyUse>,
    pub setting_groups: Vec<settings::Group>,
    /// The serial lines a launch binds, in order; the one of kind `console`
    /// is the primary console.
    pub consoles: Vec<SerialLine>,
    pub networks: Vec<NetworkAdapter>,
    pub usb_input: bool,
    pub clock: Option<Clock>,
    pub engine: BTreeMap<String, serde_json::Value>,
}

/// Such as `origin200.2.r10000-180mhz-1mb`. The processor is left out where
/// there is no choice of one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConfigurationId {
    pub arrangement: String,
    pub population: Vec<u32>,
    pub processor: Option<String>,
}

impl std::fmt::Display for ConfigurationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let population: Vec<_> = self.population.iter().map(u32::to_string).collect();
        write!(f, "{}.{}", self.arrangement, population.join("-"))?;
        match &self.processor {
            Some(processor) => write!(f, ".{processor}"),
            None => Ok(()),
        }
    }
}

impl std::str::FromStr for ConfigurationId {
    type Err = crate::Error;

    fn from_str(text: &str) -> Result<Self> {
        let bad = || format!("{text:?} is not a machine configuration");
        let mut parts = text.splitn(3, '.');
        let arrangement = parts.next().filter(|name| !name.is_empty());
        let population = parts
            .next()
            .and_then(|counts| counts.split('-').map(|n| n.parse().ok()).collect());
        Ok(Self {
            arrangement: arrangement.ok_or_else(bad)?.into(),
            population: population.ok_or_else(bad)?,
            // The app's saved lists once told iris's Octane2 apart this way.
            processor: parts.next().filter(|id| *id != "iris").map(str::to_string),
        })
    }
}

impl PartialEq<str> for ConfigurationId {
    fn eq(&self, text: &str) -> bool {
        text.parse().is_ok_and(|id: Self| id == *self)
    }
}

impl PartialEq<&str> for ConfigurationId {
    fn eq(&self, text: &&str) -> bool {
        self == *text
    }
}

/// Why an engine cannot build a machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Problem {
    /// `population`, `processor`, `memory` and so on: what kind of trouble.
    pub code: String,
    /// The part of the machine it is about, such as `graphics/widget-11`.
    pub part: String,
    pub message: String,
}

impl Problem {
    /// The code of a problem that goes once a stand-in for its part is accepted.
    pub const STAND_IN: &'static str = "stand-in";

    pub fn new(code: &str, part: &str, message: impl ToString) -> Self {
        Self {
            code: code.into(),
            part: part.into(),
            message: message.to_string(),
        }
    }
}

/// Something a machine records that the engine leaves out or replaces when it
/// builds the machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    /// As [`Problem::part`].
    pub part: String,
    pub message: String,
}

impl Difference {
    pub fn new(part: &str, message: impl ToString) -> Self {
        Self {
            part: part.into(),
            message: message.to_string(),
        }
    }
}

/// The major version of the reply form this Origami reads.
const SCHEMA: u64 = 4;

impl Description {
    /// The description in `reply`, which `engine` gave. New fields of a later
    /// minor version are ignored.
    pub fn read(engine: &str, reply: serde_json::Value) -> Result<Self> {
        #[derive(Deserialize)]
        struct Reply {
            #[serde(default)]
            target: String,
            machines: Vec<MachineType>,
            #[serde(default)]
            properties: Vec<settings::Definition>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct MachineType {
            name: String,
            #[serde(default)]
            default_topology: Option<String>,
            topologies: Vec<Topology>,
        }
        let major = &reply["schema"]["major"];
        if major.as_u64() != Some(SCHEMA) {
            return Err(format!(
                "{engine} describes its machines in schema {major}, and this Origami reads \
                 schema {SCHEMA}"
            )
            .into());
        }
        let reply: Reply = serde_json::from_value(reply)?;
        let mut topologies = vec![];
        for machine in reply.machines {
            for mut topology in machine.topologies {
                topology.default = machine.default_topology.as_ref() == Some(&topology.name);
                topology.machine.clone_from(&machine.name);
                topology.target.clone_from(&reply.target);
                topologies.push(topology);
            }
        }
        Ok(Self {
            engine: engine.into(),
            topologies,
            properties: reply.properties,
            identity: vec![],
            absent_programs: vec![],
        })
    }

    /// `error`, which says a machine is unknown, with the programs that may
    /// have it.
    pub fn with_absent_programs(&self, error: String) -> String {
        match self.absent_programs.is_empty() {
            true => error,
            false => format!(
                "{error}. Some machines need {}, which this {} does not come with",
                self.absent_programs.join(" or "),
                self.engine
            ),
        }
    }

    /// Add what another program of the same engine can build. A topology both
    /// have stays with the first.
    pub fn merge(&mut self, other: Self) {
        for topology in other.topologies {
            if self.topology(&topology.name).is_none() {
                self.topologies.push(topology);
            }
        }
        for property in other.properties {
            if !self.properties.iter().any(|p| p.name == property.name) {
                self.properties.push(property);
            }
        }
    }

    pub fn topology(&self, name: &str) -> Option<&Topology> {
        self.topologies.iter().find(|t| t.name == name)
    }

    /// Resolve the machine `machine` describes.
    pub fn build(&self, machine: &Machine) -> Result<Build> {
        let (topology, processor) = self.resolve(machine).map_err(join)?;
        Ok(topology.build(processor, &profiles::population(machine)))
    }

    /// The topology and processor of `machine`, or every reason there is none.
    fn resolve(
        &self,
        machine: &Machine,
    ) -> std::result::Result<(&Topology, &ProcessorOption), Vec<Problem>> {
        let name = machine.topology.as_deref().unwrap_or_default();
        let system = |code, message: String| Problem::new(code, "system", message);
        let topology = self.topology(name).ok_or_else(|| {
            vec![system(
                "unknown-topology",
                self.with_absent_programs(crate::migrate::unlisted_topology(&self.engine, name)),
            )]
        })?;
        let mut problems = vec![];
        if topology.product() != machine.model {
            problems.push(system(
                "unknown-topology",
                format!("{name} is no {}", machine.model),
            ));
        }
        let processor = match &machine.processor {
            None => topology.default_processor(),
            Some(id) => profiles::processor_option(self, name, id),
        };
        let population = profiles::population(machine);
        match &processor {
            Err(error) => problems.push(Problem::new("processor", "processor", error)),
            Ok(processor) if !topology.populations_of(processor).contains(&population) => problems
                .push(Problem::new(
                    "population",
                    "processor",
                    format!(
                        "{name} does not offer {} with {population:?} CPUs per node",
                        processor.id
                    ),
                )),
            Ok(_) => (),
        }
        if population.len() != machine.nodes as usize {
            problems.push(system(
                "population",
                format!(
                    "the population lists {} nodes, not {}",
                    population.len(),
                    machine.nodes
                ),
            ));
        }
        match processor {
            Ok(processor) if problems.is_empty() => Ok((topology, processor)),
            _ => Err(problems),
        }
    }

    /// Every reason this engine cannot build the machine `file` describes.
    pub fn check(&self, file: &MachineFile) -> Vec<Problem> {
        let build = match self.build_or_problems(&file.machine) {
            Ok(build) => build,
            Err(problems) => return problems,
        };
        let mut problems = self.choice_problems(&build, file);
        for drive in &file.drive {
            if let Err(error) = crate::check_target(&build, drive) {
                problems.push(Problem::new(
                    "drive",
                    &format!("drive/{}", drive.name),
                    error,
                ));
            }
        }
        if let Some(identity) = &file.identity {
            if let Err(error) = crate::check_mac(&build, &identity.mac) {
                problems.push(Problem::new("identity", "system", error));
            }
        }
        problems
    }

    fn build_or_problems(&self, machine: &Machine) -> std::result::Result<Build, Vec<Problem>> {
        let (topology, processor) = self.resolve(machine)?;
        Ok(topology.build(processor, &profiles::population(machine)))
    }

    /// What `build` does not take of the machine's memory, graphics, settings
    /// and console.
    pub(crate) fn choice_problems(&self, build: &Build, file: &MachineFile) -> Vec<Problem> {
        let mut problems = vec![];
        let memory =
            crate::memory_mib(&file.machine).and_then(|memory| crate::check_memory(build, memory));
        if let Err(error) = memory {
            problems.push(Problem::new("memory", "memory", error));
        }
        problems.extend(graphics::problems(
            self,
            &build.topology,
            build.nodes,
            &file.pipe,
        ));
        if let Err(error) = settings::validate(self, build, &self.inputs(build, file)) {
            problems.push(Problem::new("setting", "system", error));
        }
        if let Err(error) = crate::serial::console_line(build, file.machine.console.as_deref()) {
            problems.push(Problem::new("console", "system", error));
        }
        problems
    }

    /// The machine's settings, with its serial number as the setting this
    /// engine takes it in. One the machine sets itself stays.
    pub fn inputs(&self, build: &Build, file: &MachineFile) -> BTreeMap<String, String> {
        let mut inputs = file.machine.inputs.clone();
        if let (Some(serial), Some(name)) = (file.serial(), self.serial_setting(build)) {
            inputs
                .entry(name.into())
                .or_insert_with(|| serial.to_owned());
        }
        inputs
    }

    /// The setting that carries the machine's serial number.
    fn serial_setting(&self, build: &Build) -> Option<&str> {
        let own = self.identity.iter().find(|name| *name == "serial");
        let own = own.filter(|_| build.takes_identity());
        let listed = || {
            self.properties
                .iter()
                .map(|p| (&p.name, &p.role))
                .find_map(|(name, role)| {
                    let setting = build.setting(name)?;
                    (role.as_deref() == Some("serial") && setting.slots.is_none()).then_some(name)
                })
        };
        own.or_else(listed).map(String::as_str)
    }

    /// What stops the engine at the identity, parts and option boards in `file`,
    /// and what it leaves out. `stand_ins` names parts it may replace.
    pub fn check_parts(
        &self,
        build: &Build,
        file: &MachineFile,
        stand_ins: &[String],
    ) -> (Vec<Problem>, Vec<Difference>) {
        let engine = &self.engine;
        let (mut problems, mut differences) = (vec![], vec![]);
        if let (Some(serial), None) = (file.serial(), self.serial_setting(build)) {
            differences.push(Difference::new(
                "system",
                format!("{engine} does not give the machine its serial number {serial}"),
            ));
        }
        for name in settings::IDENTITY {
            let given = file.machine.inputs.contains_key(name);
            let taken = build.takes_identity() && self.identity.iter().any(|known| known == name);
            if given && !taken {
                differences.push(Difference::new(
                    "system",
                    format!("{engine} does not give the machine the {name} set for it"),
                ));
            }
        }
        let network = build.default_network();
        if let (Some(identity), Some(network)) = (&file.identity, network) {
            if network.mac.is_none() {
                differences.push(Difference::new(
                    "system",
                    format!(
                        "{engine} does not give the machine its Ethernet address {}",
                        identity.mac
                    ),
                ));
            }
        }
        for part in &file.part {
            let at = part.at.as_str();
            if !names_a_part(build, file, at) {
                problems.push(Problem::new(
                    "part",
                    at,
                    format!("the machine has no part {at}"),
                ));
                continue;
            }
            for (what, value) in [
                ("part number", &part.part_number),
                ("revision", &part.revision),
            ] {
                let Some(value) = value else { continue };
                if stand_ins.iter().any(|name| name == at) {
                    differences.push(Difference::new(
                        at,
                        format!("{engine} fits its own {at}, not {what} {value}"),
                    ));
                } else {
                    problems.push(Problem::new(
                        Problem::STAND_IN,
                        at,
                        format!(
                            "{engine} cannot fit {at} with {what} {value}; it can run with its \
                             own as a stand-in"
                        ),
                    ));
                }
            }
            if let Some(serial) = part.serial.as_ref().filter(|_| at != "system") {
                differences.push(Difference::new(
                    at,
                    format!("{engine} does not give {at} its serial number {serial}"),
                ));
            }
        }
        problems.extend(self.board_problems(build, file));
        (problems, differences)
    }

    /// Every machine it can build, before memory and boards: a list to pick
    /// from.
    pub fn configurations(&self) -> Vec<Build> {
        self.topologies
            .iter()
            .flat_map(|topology| {
                topology.processors.iter().flat_map(move |processor| {
                    topology
                        .populations_of(processor)
                        .iter()
                        .map(move |population| topology.build(processor, population))
                })
            })
            .collect()
    }

    /// The configuration `id` names, which may leave the processor to the
    /// default or name the default.
    pub fn configuration(&self, id: &ConfigurationId) -> Option<Build> {
        let topology = self.topology(&id.arrangement)?;
        let processor = match &id.processor {
            None => topology.default_processor().ok()?,
            Some(id) => topology.processor(id)?,
        };
        topology
            .populations_of(processor)
            .contains(&id.population)
            .then(|| topology.build(processor, &id.population))
    }
}

/// Whether `at` names a part `file` has, in the form [`crate::Part::at`] gives.
fn names_a_part(build: &Build, file: &MachineFile, at: &str) -> bool {
    let node = |n: &str| n.parse().is_ok_and(|n: u32| n < build.nodes);
    match at.split_once('/') {
        None => at == "system",
        Some(("graphics", slot)) => file.pipe.iter().any(|pipe| pipe.slot == slot),
        Some(("board", slot)) => file.board.iter().any(|board| board.slot == slot),
        Some(("processor" | "memory", n)) => node(n),
        Some(_) => false,
    }
}

/// The problems as one error.
fn join(problems: Vec<Problem>) -> crate::Error {
    let messages: Vec<_> = problems.into_iter().map(|p| p.message).collect();
    messages.join("; ").into()
}

impl Topology {
    /// The product it is an arrangement of. Every engine names its machine
    /// types so.
    pub fn product(&self) -> &str {
        &self.machine
    }

    pub fn default_processor(&self) -> Result<&ProcessorOption> {
        self.processors
            .iter()
            .find(|p| p.default)
            .ok_or_else(|| format!("{} names no default processor", self.name).into())
    }

    /// The processor called `id` by this engine, by another or by the
    /// vocabulary: a stored machine may have any of them.
    pub fn processor(&self, id: &str) -> Option<&ProcessorOption> {
        let ours = vocabulary::get().processor_id(id, &self.name);
        let options = || self.processors.iter();
        options().find(|p| p.id == id).or_else(|| {
            options().find(|p| vocabulary::get().processor_id(&p.id, &self.name) == ours)
        })
    }

    /// The populations it takes with `processor`.
    pub fn populations_of<'a>(&'a self, processor: &'a ProcessorOption) -> &'a [Vec<u32>] {
        processor.populations.as_ref().unwrap_or(&self.populations)
    }

    fn build(&self, processor: &ProcessorOption, population: &[u32]) -> Build {
        let nodes = population.len() as u32;
        let fitted = |min: Option<u32>| min.is_none_or(|min| nodes >= min);
        let mut settings = self.properties.clone();
        for property in &processor.properties {
            match settings.iter_mut().find(|s| s.name == property.name) {
                Some(setting) => *setting = property.clone(),
                None => settings.push(property.clone()),
            }
        }
        let mut consoles: Vec<_> = self.serial_lines.clone();
        consoles.retain(|line| line.serial.is_some() && fitted(line.min_nodes));
        consoles.sort_by_key(|line| line.serial);
        // QEMU's O2 has never spelled out its default module.
        let plain = self.plain_id || matches!(self.name.as_str(), "o2" | "o2plus");
        let spelled = self.processors.len() > 1 && !(processor.default && plain);
        Build {
            id: ConfigurationId {
                arrangement: self.name.clone(),
                population: population.to_vec(),
                processor: spelled.then(|| processor.id.clone()),
            },
            product: self.product().into(),
            topology: self.name.clone(),
            machine: self.machine.clone(),
            target: self.target.clone(),
            nodes,
            cpus: population.iter().sum(),
            cpus_per_node: population.to_vec(),
            hostid_source: self.hostid_source.clone(),
            processor: Processor {
                id: processor.id.clone(),
                part: processor.cpu_type.clone(),
                clock_hz: processor.clock_hz,
                cache_mib: processor.cache_mib,
            },
            selects_processor: !processor.default,
            memory: processor.memory.clone(),
            stores: fit(&self.stores, |s| fitted(s.min_nodes)),
            firmware: self.firmware.clone(),
            scsi_buses: fit(&self.scsi_buses, |s| fitted(s.min_nodes)),
            settings,
            setting_groups: self.property_groups.clone(),
            consoles,
            networks: fit(&self.networks, |n| fitted(n.min_nodes)),
            usb_input: self.usb_input,
            clock: self.clock.clone(),
            engine: self.engine.clone(),
        }
    }
}

fn fit<T: Clone>(items: &[T], fitted: impl Fn(&T) -> bool) -> Vec<T> {
    items.iter().filter(|item| fitted(item)).cloned().collect()
}

/// The first three bytes of an address an engine generates for a NIC, SGI's
/// own.
pub(crate) const SGI_OUI: &str = "08:00:69";

impl Build {
    /// The CPUs on each node as QEMU spells them: `2:1`.
    pub fn population(&self) -> String {
        let counts: Vec<_> = self.cpus_per_node.iter().map(u32::to_string).collect();
        counts.join(":")
    }

    /// The onboard Ethernet a launch binds and the PROM netboots from.
    pub fn default_network(&self) -> Option<&NetworkAdapter> {
        self.networks
            .iter()
            .find(|adapter| adapter.default)
            .or(self.networks.first())
    }

    /// Whether the machine takes a serial number or host id: a machine that is
    /// not SGI's has neither.
    pub fn takes_identity(&self) -> bool {
        self.hostid_source != "none"
    }

    /// The prefix the machine's addresses must start with: the one its PROM
    /// needs, else the one its default address has, else SGI's own.
    pub fn mac_prefix(&self) -> &str {
        self.default_network()
            .and_then(|adapter| adapter.mac.as_ref())
            .and_then(|mac| {
                let given = mac.required_prefix.as_deref();
                given.or(mac.emu_id_prefix.as_deref()).or_else(|| {
                    mac.default_address
                        .as_deref()
                        .and_then(|address| address.get(..SGI_OUI.len()))
                })
            })
            .unwrap_or(SGI_OUI)
    }

    /// The SCSI bus a drive's `bus` number names: the buses in order,
    /// whatever the engine calls each (`scsi.0`, `aic0.0`).
    pub fn scsi_bus(&self, index: u32) -> Option<&ScsiBus> {
        self.scsi_buses.get(index as usize)
    }

    /// That bus's name in the engine; `scsi.N` for a number the machine lacks.
    pub fn scsi_bus_name(&self, index: u32) -> String {
        self.scsi_bus(index)
            .map_or_else(|| format!("scsi.{index}"), |bus| bus.bus.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{test_machines, Identity, OptionBoard, Part};
    use serde_json::json;

    #[test]
    fn an_engine_says_what_it_leaves_out_of_a_machine() {
        let mut machines = test_machines();
        let build = machines
            .configurations()
            .into_iter()
            .find(|build| build.topology == "origin2000-deskside")
            .unwrap();
        let mut file = file_of(&build);
        file.identity.as_mut().unwrap().serial = Some("K1".into());
        file.board.push(OptionBoard {
            slot: "io1".into(),
            board: "io6".into(),
        });
        let check = |machines: &Description, file: &MachineFile| {
            let (problems, differences) = machines.check_parts(&build, file, &[]);
            let messages = |m: Vec<String>| m.join("; ");
            (
                messages(problems.into_iter().map(|p| p.message).collect()),
                messages(differences.into_iter().map(|d| d.message).collect()),
            )
        };
        let left_out = "qemu does not give the machine its serial number K1";
        assert_eq!(check(&machines, &file), ("".into(), left_out.into()));

        // An engine may take the serial as a setting only some machines have.
        let mut property = machines.properties[0].clone();
        property.name = "chassis-serial".into();
        property.role = Some("serial".into());
        machines.properties.push(property);
        let mut build = build.clone();
        build.settings.push(settings::PropertyUse {
            name: "chassis-serial".into(),
            slots: None,
            required: false,
            default: None,
            default_provenance: None,
            choices: vec![],
        });
        assert_eq!(machines.inputs(&build, &file)["chassis-serial"], "K1");
        machines.identity = vec!["serial".into()];
        assert_eq!(machines.inputs(&build, &file)["serial"], "K1");
        assert_eq!(check(&machines, &file), ("".into(), "".into()));

        file.board[0].board = "menet".into();
        file.part.push(Part {
            at: "graphics/io9".into(),
            ..Default::default()
        });
        let (problems, _) = check(&machines, &file);
        assert_eq!(
            problems,
            "the machine has no part graphics/io9; io1 takes no menet; it takes io6, io6g"
        );
    }

    fn file_of(build: &Build) -> MachineFile {
        let identity = Identity::new("08:00:69:01:02:03", Some(1));
        crate::model::Machine::from_build(build, None, Some(identity), vec![], BTreeMap::new())
            .to_file()
    }

    fn description(engine: &str, topology: &str, processors: &[&str]) -> Description {
        let processors: Vec<_> = processors
            .iter()
            .enumerate()
            .map(|(index, id)| {
                json!({"id": id, "default": index == 0, "cpu-type": "R9", "clock-hz": 9_000_000,
                       "cache-mib": 1, "memory": {"accepted-mib": [64], "default-mib": 64}})
            })
            .collect();
        let topology = json!({"name": topology, "populations": [[1]], "processors": processors});
        let machines = json!([{"name": "m", "topologies": [topology]}]);
        Description::read(
            engine,
            json!({"schema": {"major": 4}, "machines": machines}),
        )
        .unwrap()
    }

    #[test]
    fn a_stored_processor_resolves_whatever_the_engine_calls_it() {
        let machine = |stored: &str| -> Machine {
            toml::from_str(&format!(
                "model = \"m\"\ntopology = \"octane2\"\nprocessor = \"{stored}\"\n\
                 nodes = 1\ncpus_per_node = 1\nmemory_per_node = \"64MiB\"\n"
            ))
            .unwrap()
        };
        let resolved = |machines: &Description, stored: &str| {
            machines.build(&machine(stored)).map(|b| b.processor.id)
        };
        let (r10000, r12000) = ("r10000-195mhz-1mb", "r12000-360mhz-2mb");
        let new = description("qemu", "octane2", &[r12000]);
        assert_eq!(resolved(&new, "cpu0").unwrap(), r12000);
        assert_eq!(resolved(&new, r12000).unwrap(), r12000);
        assert!(resolved(&new, "r10000-195mhz").is_err());
        let old = description("qemu", "octane2", &["cpu0"]);
        assert_eq!(resolved(&old, r12000).unwrap(), "cpu0");
        assert_eq!(resolved(&old, "cpu0").unwrap(), "cpu0");
        let iris = description("iris", "octane2", &[r10000, r12000]);
        assert_eq!(resolved(&iris, "r10000-195mhz").unwrap(), r10000);
        assert_eq!(resolved(&iris, "cpu0").unwrap(), r12000);
    }

    #[test]
    fn what_the_vocabulary_lacks_is_usable_and_shown_by_its_engine_name() {
        let machines = description("qemu", "newbox", &["r9-1mb", "r9-new"]);
        let builds = machines.configurations();
        let labels: Vec<_> = builds.iter().map(crate::listing::build_label).collect();
        assert_eq!(
            labels,
            ["newbox, 1 CPU", "newbox, 1 CPU, R9 9 MHz, 1 MB cache"]
        );
        for build in &builds {
            assert_eq!(profiles::default_memory(build), 64);
            assert!(machines.configuration(&build.id).is_some());
        }
    }
}
