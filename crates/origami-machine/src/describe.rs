//! What an engine can build, in its own names, and the one machine a launch
//! reads: a [`Build`], computed from a [`Description`] when needed, never stored.

use crate::modules::{board_name, Cable, Module};
use crate::{graphics, settings, vocabulary, Machine, MachineFile, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Everything one engine can build.
#[derive(Clone, Debug, Default)]
pub struct Description {
    /// The id of the engine that gave it.
    pub engine: String,
    pub machines: Vec<MachineType>,
    /// The machines of the standard sizes and processors, each whole.
    pub builds: Vec<Build>,
    /// The modules a machine can be made of.
    pub modules: Vec<ModuleType>,
    /// What each property a machine lists is, written once.
    pub properties: Vec<settings::Definition>,
    /// The settings of the machine's own identity it takes on every machine
    /// without listing them, such as `serial`.
    pub identity: Vec<String>,
    /// The engine's programs that are not installed. Each builds machines of
    /// its own, which are then not in this description.
    pub absent_programs: Vec<String>,
    /// Where the engine can be asked about a machine that is not in `builds`.
    pub ask: Option<Ask>,
}

/// A product as the engine builds it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MachineType {
    pub name: String,
    /// The engine program that has it, for an engine of several.
    #[serde(default)]
    pub target: String,
    /// The first is the default.
    #[serde(default)]
    pub sizes: Vec<Size>,
    pub processors: Vec<ProcessorOption>,
    /// The types of module it can list; empty for a machine that is one.
    #[serde(default)]
    pub modules: Vec<String>,
    #[serde(default)]
    pub max_modules: Option<u32>,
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
}

/// A size SGI sold: processors, and the node boards they are on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Size {
    pub smp: u32,
    pub nodes: u32,
}

/// A kind of module, with what it takes.
#[derive(Clone, Debug, Deserialize)]
pub struct ModuleType {
    pub name: String,
    pub description: String,
    /// The letter its locations have; absent for a module that is numbered.
    #[serde(default)]
    pub letter: Option<String>,
    /// The most node boards it holds.
    pub nodes: u32,
    pub processors: Vec<ProcessorOption>,
    pub ports: Vec<String>,
}

/// A processor module a machine takes.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ProcessorOption {
    pub id: String,
    #[serde(default)]
    pub default: bool,
    /// The part, such as `R10000`.
    pub cpu_type: String,
    pub clock_hz: u64,
    pub cache_mib: u32,
    /// The counts of it a node board takes, the fullest first.
    #[serde(default)]
    pub cpus_per_node: Vec<u32>,
    pub memory: Memory,
}

/// A machine by what decides how it is built.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub product: String,
    /// The CPUs on each node board; empty for the usual size.
    pub population: Vec<u32>,
    pub processor: Option<String>,
    /// Empty for the standard machine of that size.
    pub modules: Vec<Module>,
    /// Empty for the standard cabling.
    pub cables: Vec<Cable>,
}

impl Request {
    /// The CPU count of each node board.
    pub fn counts_mut(&mut self) -> impl Iterator<Item = &mut u32> {
        let boards = self.modules.iter_mut().flat_map(|module| &mut module.nodes);
        self.population.iter_mut().chain(boards)
    }
}

type Answer = std::result::Result<serde_json::Value, Vec<Problem>>;
type Question = dyn Fn(&MachineType, &Request) -> Answer + Send + Sync;

/// Asks the engine for the configuration of one machine, once for each.
#[derive(Clone)]
pub struct Ask {
    question: Arc<Question>,
    /// Whether every standard machine is known already.
    modules_only: bool,
    answers: Arc<Mutex<Vec<(Request, Answer)>>>,
}

impl std::fmt::Debug for Ask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ask")
    }
}

impl Ask {
    pub fn new(
        question: impl Fn(&MachineType, &Request) -> Answer + Send + Sync + 'static,
    ) -> Self {
        Self {
            question: Arc::new(question),
            modules_only: false,
            answers: Arc::default(),
        }
    }

    /// One asked about machines that list their modules, and no others.
    pub fn for_modules(
        question: impl Fn(&MachineType, &Request) -> Answer + Send + Sync + 'static,
    ) -> Self {
        Self {
            modules_only: true,
            ..Self::new(question)
        }
    }

    fn configuration(&self, machine: &MachineType, request: &Request) -> Answer {
        let mut answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, answer)) = answers.iter().find(|(asked, _)| asked == request) {
            return answer.clone();
        }
        let answer = (self.question)(machine, request);
        // An engine that could not be asked may answer the next time.
        let failed = |problems: &Vec<Problem>| problems.iter().any(|p| p.code == "engine");
        if !answer.as_ref().is_err_and(failed) {
            answers.push((request.clone(), answer.clone()));
        }
        answer
    }
}

/// The memory each node takes, in MiB.
#[derive(Clone, Debug, PartialEq, Deserialize)]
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
    /// The location of the module it is in; absent in a machine of one.
    #[serde(default)]
    pub at: Option<String>,
    /// Its name by location, `001c10-node3-flash`, where it has one.
    #[serde(skip)]
    pub place: Option<String>,
    /// Whether its file has that name, as in a machine that lists its modules.
    #[serde(skip)]
    by_place: bool,
    /// The engine's own name for it, where it is not `name`.
    #[serde(default)]
    pub property: Option<String>,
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

    /// What the engine calls it.
    pub fn property(&self) -> &str {
        self.property.as_ref().unwrap_or(&self.name)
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
    /// As [`Store::at`].
    #[serde(default)]
    pub at: Option<String>,
    pub targets: Vec<u32>,
    /// The bus's kind, such as `fc-loop` for a Fibre Channel private loop.
    #[serde(rename = "type", default)]
    pub kind: String,
    /// The block size a CD-ROM here must have for the PROM to read it.
    #[serde(default)]
    pub cdrom_block_size: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct BoardSlot {
    pub name: String,
    /// As [`graphics::Slot::engine_name`].
    #[serde(skip)]
    pub engine_name: Option<String>,
    /// As [`Store::at`].
    #[serde(default)]
    pub at: Option<String>,
    /// The board that is there when none is named.
    #[serde(default)]
    pub default: Option<String>,
    /// The `-device` properties that put a board here.
    #[serde(default)]
    pub placement: Vec<graphics::Property>,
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
    /// As [`Store::at`].
    #[serde(default)]
    pub at: Option<String>,
    /// Its place in the order a launch binds serial lines; absent for a line
    /// bound some other way.
    #[serde(default)]
    pub serial: Option<u32>,
    /// What the line needs typed once after power-on and each reset to become a console, such as
    /// the Ctrl-D that leaves an L1's command mode.
    #[serde(default)]
    pub start_input: Vec<u8>,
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

/// One machine as an engine builds it.
#[derive(Clone, Debug)]
pub struct Build {
    pub id: ConfigurationId,
    pub product: String,
    /// The engine's program; see [`MachineType`].
    pub target: String,
    pub nodes: u32,
    /// The CPUs in all.
    pub cpus: u32,
    pub cpus_per_node: Vec<u32>,
    /// Empty for a machine with no modules to name.
    pub modules: Vec<Module>,
    pub cables: Vec<Cable>,
    /// Whether the cables are given, and not the standard ones.
    pub cabled: bool,
    /// Whether machine.toml lists its modules. Its files and serial lines are
    /// then named by location, and by number otherwise.
    pub listed: bool,
    pub hostid_source: String,
    pub processor: Processor,
    /// Whether the processor module is another than the product's default,
    /// which a machine then stores.
    pub selects_processor: bool,
    pub memory: Memory,
    pub stores: Vec<Store>,
    pub firmware: Vec<Firmware>,
    /// The graphics pipes it takes; absent where it has no graphics slot.
    pub graphics: Option<graphics::Graphics>,
    /// The slots that take option boards other than graphics.
    pub board_slots: Vec<BoardSlot>,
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
    /// What only one engine's adapter reads, keyed by engine id.
    pub engine: BTreeMap<String, serde_json::Value>,
}

/// One machine as an engine writes it: what depends on its size, processor
/// and modules.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Configuration {
    machine: String,
    #[serde(default)]
    listed: bool,
    #[serde(default)]
    cabled: bool,
    population: Vec<u32>,
    processor: String,
    #[serde(default)]
    modules: Vec<Module>,
    #[serde(default)]
    cables: Vec<Cable>,
    #[serde(default)]
    stores: Vec<Store>,
    #[serde(default)]
    firmware: Vec<Firmware>,
    #[serde(default)]
    graphics: Option<graphics::Graphics>,
    #[serde(default)]
    board_slots: Vec<BoardSlot>,
    #[serde(default)]
    scsi_buses: Vec<ScsiBus>,
    /// Absent where these modules have USB if the machine can.
    #[serde(default)]
    usb_input: Option<bool>,
    #[serde(default)]
    networks: Vec<NetworkAdapter>,
    #[serde(default)]
    serial_lines: Vec<SerialLine>,
    #[serde(default)]
    properties: Vec<settings::PropertyUse>,
    #[serde(default)]
    property_groups: Vec<settings::Group>,
    #[serde(default)]
    engine: BTreeMap<String, serde_json::Value>,
}

/// Such as `origin200.2.r12000-270mhz-4mb`. The processor is left out where it
/// is the product's default.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConfigurationId {
    pub product: String,
    pub population: Vec<u32>,
    pub processor: Option<String>,
    /// The modules of a machine that lists them, each `LOCATION=TYPE`.
    pub modules: Vec<String>,
}

impl std::fmt::Display for ConfigurationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.product, spell_population(&self.population))?;
        if let Some(processor) = &self.processor {
            write!(f, ".{processor}")?;
        }
        self.modules.iter().try_for_each(|m| write!(f, "+{m}"))
    }
}

/// `2-1`, and `128x4` where many boards have the same count.
pub(crate) fn spell_population(population: &[u32]) -> String {
    let same = population.iter().all(|count| *count == population[0]);
    if same && population.len() > 4 {
        return format!("{}x{}", population.len(), population[0]);
    }
    let counts: Vec<_> = population.iter().map(u32::to_string).collect();
    counts.join("-")
}

fn read_population(text: &str) -> Option<Vec<u32>> {
    if let Some((boards, count)) = text.split_once('x') {
        let boards = boards.parse().ok().filter(|n| (1..=1024).contains(n))?;
        return Some(vec![count.parse().ok()?; boards]);
    }
    text.split('-').map(|n| n.parse().ok()).collect()
}

impl std::str::FromStr for ConfigurationId {
    type Err = crate::Error;

    fn from_str(text: &str) -> Result<Self> {
        let bad = || format!("{text:?} is not a machine configuration");
        let mut modules = text.split('+');
        let mut parts = modules.next().unwrap_or_default().splitn(3, '.');
        let product = parts.next().filter(|name| !name.is_empty());
        let population = parts.next().and_then(read_population);
        Ok(Self {
            product: product.ok_or_else(bad)?.into(),
            population: population.ok_or_else(bad)?,
            // The app's saved lists once told iris's Octane2 apart this way.
            processor: parts.next().filter(|id| *id != "iris").map(str::to_string),
            modules: modules.map(str::to_string).collect(),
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
    /// The code of a problem that goes once the drive in its part is folded.
    pub const UNFOLDED: &'static str = "unfolded";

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

impl Store {
    /// A store of `build` that the engine does not list.
    pub fn new(name: &str, size: u64, initial: &str) -> Self {
        Self {
            name: name.into(),
            size,
            read_only: false,
            initial: initial.into(),
            at: None,
            place: None,
            by_place: false,
            property: None,
            bind: None,
        }
    }

    /// Its file under `state/`.
    pub fn file(&self) -> String {
        self.file_named(self.by_place)
    }

    /// The file it has where its machine lists the modules, whether it does.
    pub fn listed_file(&self) -> String {
        self.file_named(true)
    }

    /// The file it would have if the machine were written the other way.
    pub fn other_file(&self) -> String {
        self.file_named(!self.by_place)
    }

    fn file_named(&self, by_place: bool) -> String {
        let place = self.place.as_ref().filter(|_| by_place);
        format!("{}.raw", place.unwrap_or(&self.name))
    }
}

/// `name` split at its first number.
fn numbered(name: &str) -> (&str, &str) {
    let digit = |c: char| c.is_ascii_digit();
    let start = name.find(digit).unwrap_or(name.len());
    let rest = name[start..].trim_start_matches(digit);
    (&name[..start], rest)
}

/// Name `stores` by module and place in it. An engine numbers them through the
/// machine, so its numbers follow the order the modules are listed in; one of a
/// board in `slots`, each with its module, has the slot's name, which has the
/// slot's own number.
fn place_stores(stores: &mut [Store], slots: &[(String, Option<String>)]) {
    let mut seen: Vec<(String, String)> = vec![];
    for store in stores {
        let Some(at) = &store.at else { continue };
        // `io1-flash` of the second IO board is not of a slot `io1` in another module.
        let of_slot = |(slot, in_module): &(String, Option<String>)| {
            let rest = store.name.strip_prefix(slot.as_str());
            in_module.as_ref() == Some(at) && rest.is_some_and(|rest| rest.starts_with('-'))
        };
        if slots.iter().any(of_slot) {
            let own = counted(&store.name).map_or(&*store.name, |(_, own)| own);
            store.place = Some(format!("{at}-{own}"));
            continue;
        }
        let (start, end) = numbered(&store.name);
        let kind = (at.clone(), format!("{start}#{end}"));
        let number = seen.iter().filter(|known| **known == kind).count();
        let number = match start.len() < store.name.len() {
            true => number.to_string(),
            false => String::new(),
        };
        store.place = Some(format!("{at}-{start}{number}{end}"));
        seen.push(kind);
    }
}

/// The `m` and `io5` of `m1-io5`, or the `gbrick` and `pipe0-pipe` of
/// `gbrick1-pipe0-pipe`: an engine counts the modules a slot can be in.
fn counted(name: &str) -> Option<(&str, &str)> {
    let (module, own) = name.split_once('-')?;
    let kind = module.trim_end_matches(|c: char| c.is_ascii_digit());
    (["m", "gbrick"].contains(&kind) && kind != module).then_some((kind, own))
}

/// A slot of a machine and the module it is in.
pub struct SlotName<'a> {
    pub name: &'a str,
    engine_name: Option<&'a str>,
    pub at: Option<&'a str>,
}

impl SlotName<'_> {
    /// Its name within its module.
    pub fn own(&self) -> &str {
        let name = self.name.rsplit('/').next().unwrap_or(self.name);
        counted(name).map_or(name, |(_, own)| own)
    }
}

struct SlotNames<'a> {
    at: &'a mut Option<String>,
    name: &'a mut String,
    engine_name: &'a mut Option<String>,
}

impl SlotNames<'_> {
    /// Name the slot by its module and its place there: `2/io5`.
    fn place(self) {
        if let (Some(at), None) = (self.at, &self.engine_name) {
            let own = counted(self.name).map_or(self.name.as_str(), |(_, own)| own);
            let name = format!("{at}/{own}");
            *self.engine_name = Some(std::mem::replace(self.name, name));
        }
    }
}

fn slots<'a>(
    graphics: &'a mut Option<graphics::Graphics>,
    boards: &'a mut [BoardSlot],
) -> impl Iterator<Item = SlotNames<'a>> {
    let pipes = graphics.iter_mut().flat_map(|graphics| &mut graphics.slots);
    let pipes = pipes.map(|slot| SlotNames {
        at: &mut slot.at,
        name: &mut slot.name,
        engine_name: &mut slot.engine_name,
    });
    pipes.chain(boards.iter_mut().map(|slot| SlotNames {
        at: &mut slot.at,
        name: &mut slot.name,
        engine_name: &mut slot.engine_name,
    }))
}

impl SerialLine {
    /// What it is called within its module: `ioc3_a`, where an engine that
    /// counts the node boards has `ioc3_a_node1`.
    pub fn own_name(&self) -> Option<String> {
        let name = self.chardev.as_deref()?;
        let name = name.rsplit_once('/').map_or(name, |(_, own)| own);
        let node = ["_node", "-node"].iter();
        let split = node.filter_map(|node| name.split_once(node)).next();
        Some(match split {
            Some((start, end)) => {
                let end = end.trim_start_matches(|c: char| c.is_ascii_digit());
                format!("{start}{end}")
            }
            None => name.into(),
        })
    }
}

impl Description {
    /// The description in `reply`, which `engine` gave, with the machines of
    /// the standard sizes as `configurations`. Unknown fields are ignored.
    pub fn read(engine: &str, reply: serde_json::Value) -> Result<Self> {
        #[derive(Deserialize)]
        struct Reply {
            #[serde(default)]
            target: String,
            machines: Vec<MachineType>,
            #[serde(default)]
            modules: Vec<ModuleType>,
            #[serde(default)]
            properties: Vec<settings::Definition>,
            configurations: Vec<serde_json::Value>,
        }
        let reply: Reply = serde_json::from_value(reply)?;
        let mut description = Self {
            engine: engine.into(),
            machines: reply.machines,
            modules: reply.modules,
            properties: reply.properties,
            ..Self::default()
        };
        for machine in &mut description.machines {
            if machine.target.is_empty() {
                machine.target.clone_from(&reply.target);
            }
        }
        for configuration in reply.configurations {
            let build = description.assemble(configuration)?;
            description.builds.push(build);
        }
        Ok(description)
    }

    /// The machine an engine's `configuration` is.
    fn assemble(&self, configuration: serde_json::Value) -> Result<Build> {
        let mut config: Configuration = serde_json::from_value(configuration)?;
        // An engine need not say where the parts of a one-module machine are. One
        // that says it of any leaves out those that go with no module.
        if let [only] = &config.modules[..] {
            let stores = config.stores.iter_mut().map(|store| &mut store.at);
            let lines = config.serial_lines.iter_mut().map(|line| &mut line.at);
            let slots = slots(&mut config.graphics, &mut config.board_slots);
            let buses = config.scsi_buses.iter_mut().map(|bus| &mut bus.at);
            let parts = stores.chain(lines).chain(buses);
            let mut parts: Vec<_> = parts.chain(slots.map(|slot| slot.at)).collect();
            if parts.iter().all(|at| at.is_none()) {
                for at in &mut parts {
                    **at = Some(only.at.clone());
                }
            }
        }
        let places = slots(&mut config.graphics, &mut config.board_slots);
        let places: Vec<_> = places.map(|s| (s.name.clone(), s.at.clone())).collect();
        place_stores(&mut config.stores, &places);
        for slot in slots(&mut config.graphics, &mut config.board_slots) {
            // `m1-io5` is in the second module of the list.
            if counted(slot.name).is_some_and(|(kind, _)| kind == "m") {
                slot.place();
            }
        }
        if let Some(graphics) = &mut config.graphics {
            graphics.fit_by_default(vocabulary::get().default_board(&config.machine));
        }
        // `properties` may leave out a setting the engine would ignore.
        let defined = |name: &str| self.properties.iter().any(|p| p.name == name);
        config.properties.retain(|used| defined(&used.name));
        let machine = self.machine(&config.machine);
        let machine =
            machine.ok_or_else(|| format!("{} lists no {}", self.engine_name(), config.machine))?;
        let processor = self
            .processors(machine, &config.modules)
            .find(|p| p.id == config.processor)
            .ok_or_else(|| format!("{} lists no processor {}", machine.name, config.processor))?;
        let usual = machine.processors.iter().find(|p| p.default);
        let selects_processor = usual.is_none_or(|usual| usual.id != processor.id);
        let mut consoles = config.serial_lines;
        consoles.retain(|line| line.serial.is_some());
        consoles.sort_by_key(|line| line.serial);
        let build = Build {
            id: ConfigurationId {
                product: machine.name.clone(),
                population: config.population.clone(),
                processor: selects_processor.then(|| processor.id.clone()),
                modules: vec![],
            },
            product: machine.name.clone(),
            target: machine.target.clone(),
            nodes: config.population.len() as u32,
            cpus: config.population.iter().sum(),
            hostid_source: machine.hostid_source.clone(),
            processor: Processor {
                id: processor.id.clone(),
                part: processor.cpu_type.clone(),
                clock_hz: processor.clock_hz,
                cache_mib: processor.cache_mib,
            },
            selects_processor,
            memory: processor.memory.clone(),
            usb_input: machine.usb_input && config.usb_input != Some(false),
            clock: machine.clock.clone(),
            cpus_per_node: config.population,
            modules: config.modules,
            cables: config.cables,
            cabled: config.cabled,
            listed: false,
            stores: config.stores,
            firmware: config.firmware,
            graphics: config.graphics,
            board_slots: config.board_slots,
            scsi_buses: config.scsi_buses,
            settings: config.properties,
            setting_groups: config.property_groups,
            consoles,
            networks: config.networks,
            engine: config.engine,
        };
        Ok(match config.listed {
            true => build.listing_modules(),
            false => build,
        })
    }

    /// The processors `machine` takes, with those only its `modules` take.
    fn processors<'a>(
        &'a self,
        machine: &'a MachineType,
        modules: &'a [Module],
    ) -> impl Iterator<Item = &'a ProcessorOption> {
        let kinds = modules.iter().filter_map(|m| self.module(&m.kind));
        let own = kinds.flat_map(|kind| &kind.processors);
        machine.processors.iter().chain(own)
    }

    pub(crate) fn engine_name(&self) -> String {
        engine_name(&self.engine)
    }

    /// `error`, which says a machine is unknown, with the programs that may
    /// have it.
    pub fn with_absent_programs(&self, error: String) -> String {
        match self.absent_programs.is_empty() {
            true => error,
            false => format!(
                "{error}. Some machines need {}, which this {} does not come with",
                self.absent_programs.join(" or "),
                self.engine_name()
            ),
        }
    }

    /// Add what another program of the same engine can build. A machine both
    /// have stays with the first.
    pub fn merge(&mut self, other: Self) {
        let ours: Vec<_> = self.machines.iter().map(|m| m.name.clone()).collect();
        let new = |name: &String| !ours.contains(name);
        let machines = other.machines.into_iter();
        self.machines.extend(machines.filter(|m| new(&m.name)));
        let builds = other.builds.into_iter();
        self.builds.extend(builds.filter(|b| new(&b.product)));
        for module in other.modules {
            if self.module(&module.name).is_none() {
                self.modules.push(module);
            }
        }
        for property in other.properties {
            if !self.properties.iter().any(|p| p.name == property.name) {
                self.properties.push(property);
            }
        }
    }

    pub fn machine(&self, product: &str) -> Option<&MachineType> {
        self.machines.iter().find(|m| m.name == product)
    }

    pub fn module(&self, kind: &str) -> Option<&ModuleType> {
        self.modules.iter().find(|m| m.name == kind)
    }

    /// Resolve the machine `machine` describes.
    pub fn build(&self, machine: &Machine) -> Result<Build> {
        self.resolve(machine).map_err(join)
    }

    fn resolve(&self, machine: &Machine) -> std::result::Result<Build, Vec<Problem>> {
        self.find(&machine.request())
    }

    /// The modules not at a location of their own that fits their type. Files
    /// are named after locations, so nothing else may get past here.
    fn misplaced(&self, modules: &[Module]) -> Vec<Problem> {
        let problem = |(index, module): (usize, &Module)| {
            let Module { at, kind, .. } = module;
            let letter = crate::modules::location_letter(at);
            let wants = self.module(kind).map(|kind| kind.letter.as_deref());
            let error = if letter.is_none() {
                format!("{at:?} is not a location: a number, or as in 001c07 a rack, letter and unit up to 62")
            } else if modules[..index].iter().any(|other| other.at == *at) {
                format!("two modules are at {at}")
            } else if wants.is_some() && letter != wants {
                let wants = wants.flatten().map_or("a number".into(), |letter| {
                    format!("rack, letter and unit as in 001{letter}07")
                });
                format!("{kind} takes {wants} as its location, not {at}")
            } else {
                return None;
            };
            Some(Problem::new("module", at, error))
        };
        modules.iter().enumerate().filter_map(problem).collect()
    }

    /// The machine `request` describes, or every reason there is none.
    pub fn find(&self, request: &Request) -> std::result::Result<Build, Vec<Problem>> {
        let product = &request.product;
        let problem = |code, part, message| vec![Problem::new(code, part, message)];
        let machine = self.machine(product).ok_or_else(|| {
            let error = format!("{} has no {product}", self.engine_name());
            problem("machine", "system", self.with_absent_programs(error))
        })?;
        let made_of = |build: &&Build| {
            build.product == *product
                && match request.modules.is_empty() {
                    true => !build.listed,
                    false => {
                        let cables = &request.cables;
                        build.modules == request.modules
                            && match cables.is_empty() {
                                true => !build.cabled,
                                false => same_cables(&build.cables, cables),
                            }
                    }
                }
        };
        let sized = |build: &&Build| {
            request.population.is_empty() || build.cpus_per_node == request.population
        };
        let processor = |build: &&Build| match &request.processor {
            None => !build.selects_processor,
            Some(id) => names_processor(product, &build.processor.id, id),
        };
        let as_written = |build: Build| match request.modules.is_empty() {
            true => build,
            false => Build {
                cabled: !request.cables.is_empty(),
                ..build.listing_modules()
            },
        };
        let problems = self.misplaced(&request.modules);
        if !problems.is_empty() {
            return Err(problems);
        }
        let usual = |build: &&Build| {
            let size = machine.sizes.first();
            size.is_some_and(|size| (size.nodes, size.smp) == (build.nodes, build.cpus))
        };
        let found = self.builds.iter().filter(made_of).filter(sized);
        if let Some(build) = found.filter(processor).min_by_key(|build| !usual(build)) {
            return Ok(as_written(build.clone()));
        }
        let id = match &request.processor {
            None => None,
            Some(id) => {
                let mut known = self.processors(machine, &request.modules);
                let known = known.find(|p| names_processor(product, &p.id, id));
                Some(known.map(|p| p.id.clone()).ok_or_else(|| {
                    let error = crate::profiles::no_processor(machine, id);
                    problem("processor", "processor", error)
                })?)
            }
        };
        let ask = self.ask.as_ref();
        if let Some(ask) = ask.filter(|ask| !ask.modules_only || !request.modules.is_empty()) {
            let request = Request {
                processor: id,
                ..request.clone()
            };
            let answer = ask.configuration(machine, &request)?;
            let build = self.assemble(answer).map(as_written);
            return build.map_err(|error| problem("engine", "system", error.to_string()));
        }
        if !request.modules.is_empty() {
            let error = format!("{} does not build this {product}", self.engine_name());
            return Err(problem("module", "system", error));
        }
        let mut offered: Vec<_> = self
            .builds
            .iter()
            .filter(made_of)
            .filter(processor)
            .collect();
        offered.dedup_by_key(|build| build.cpus_per_node.clone());
        let offered: Vec<_> = offered
            .iter()
            .map(|b| spell_population(&b.cpus_per_node))
            .collect();
        Err(problem(
            "population",
            "processor",
            format!(
                "{product} with {} does not take the processors {}; choose {}",
                id.as_deref().unwrap_or("its usual processor"),
                spell_population(&request.population),
                offered.join(" or ")
            ),
        ))
    }

    /// Every reason this engine cannot build the machine `file` describes.
    pub fn check(&self, file: &MachineFile) -> Vec<Problem> {
        let build = match self.resolve(&file.machine) {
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

    /// What `build` does not take of the machine's memory, graphics, settings
    /// and console.
    pub(crate) fn choice_problems(&self, build: &Build, file: &MachineFile) -> Vec<Problem> {
        let mut problems = vec![];
        let memory =
            crate::memory_mib(&file.machine).and_then(|memory| crate::check_memory(build, memory));
        if let Err(error) = memory {
            problems.push(Problem::new("memory", "memory", error));
        }
        problems.extend(graphics::problems(build, &file.pipe));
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
        let engine = self.engine_name();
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
            let part_name = part_name(at);
            if !names_a_part(build, file, at) {
                problems.push(Problem::new(
                    "part",
                    at,
                    format!("the machine has no {part_name}"),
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
                        format!("{engine} fits its own {part_name}, not {what} {value}"),
                    ));
                } else {
                    problems.push(Problem::new(
                        Problem::STAND_IN,
                        at,
                        format!(
                            "{engine} cannot fit {part_name} with {what} {value}; it can run with its \
                             own as a stand-in"
                        ),
                    ));
                }
            }
            if let Some(serial) = part.serial.as_ref().filter(|_| at != "system") {
                differences.push(Difference::new(
                    at,
                    format!("{engine} does not give {part_name} its serial number {serial}"),
                ));
            }
        }
        problems.extend(self.board_problems(build, file));
        (problems, differences)
    }

    /// The standard machine `id` names.
    pub fn configuration(&self, id: &ConfigurationId) -> Option<Build> {
        let mut builds = self.builds.iter().filter(|build| {
            let own = &build.id;
            (&own.product, &own.population, &own.modules)
                == (&id.product, &id.population, &id.modules)
        });
        let processor = |build: &&Build| match &id.processor {
            None => !build.selects_processor,
            Some(name) => names_processor(&id.product, &build.processor.id, name),
        };
        builds.find(processor).cloned()
    }
}

/// Whether `name` is the processor `id` of `product`, as this engine, another
/// or the vocabulary calls it: a stored machine may have any of them.
fn names_processor(product: &str, id: &str, name: &str) -> bool {
    let ours = |name| vocabulary::get().processor_id(name, product);
    id == name || ours(id) == ours(name)
}

/// Whether both lists join the same ports.
fn same_cables(a: &[Cable], b: &[Cable]) -> bool {
    let sorted = |cables: &[Cable]| {
        let mut ends: Vec<_> = cables.iter().map(|cable| cable.ends.clone()).collect();
        ends.iter_mut().for_each(|ends| ends.sort());
        ends.sort();
        ends
    };
    sorted(a) == sorted(b)
}

/// The engine as a person knows it; the id stays `qemu` or `iris` in files
/// and on the command line.
pub fn engine_name(id: &str) -> String {
    match id {
        "qemu" => "QEMU (Origami)".into(),
        "iris" => "Iris".into(),
        other => other.into(),
    }
}

/// `processor/0` as a person reads it: `processor 0`.
pub fn part_name(at: &str) -> String {
    at.replacen('/', " ", 1)
}

/// Whether `at` names a part `file` has, in the form [`crate::Part::at`] gives.
fn names_a_part(build: &Build, file: &MachineFile, at: &str) -> bool {
    match at.split_once('/') {
        None => at == "system",
        Some(("graphics", slot)) => file.pipe.iter().any(|pipe| pipe.slot == slot),
        Some(("board", slot)) => file.board.iter().any(|board| board.slot == slot),
        Some(("processor" | "memory", n)) => build.board_names().iter().any(|name| name == n),
        Some(_) => false,
    }
}

/// The problems as one error.
pub fn join(problems: Vec<Problem>) -> crate::Error {
    Box::new(Problems(problems))
}

/// [`join`]'s error, for a caller that shows each problem where it belongs.
#[derive(Clone, Debug)]
pub struct Problems(pub Vec<Problem>);

impl std::fmt::Display for Problems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = |p: &Problem| match p.code.as_str() {
            // An engine need not say again which module, port or cable it means.
            "module" | "cable" if p.part != "system" && !p.message.contains(&p.part) => {
                format!("{}: {}", p.part, p.message)
            }
            _ => p.message.clone(),
        };
        let messages: Vec<_> = self.0.iter().map(message).collect();
        f.write_str(&messages.join("; "))
    }
}

impl std::error::Error for Problems {}

/// The first three bytes of an address an engine generates for a NIC, SGI's
/// own.
pub(crate) const SGI_OUI: &str = "08:00:69";

impl Build {
    /// The same machine where machine.toml lists its modules.
    fn listing_modules(mut self) -> Self {
        self.listed = true;
        for store in &mut self.stores {
            store.by_place = true;
        }
        for line in &mut self.consoles {
            if let (Some(at), Some(own)) = (&line.at, line.own_name()) {
                line.chardev = Some(format!("{at}/{own}"));
            }
        }
        for slot in slots(&mut self.graphics, &mut self.board_slots) {
            slot.place();
        }
        let modules = self.modules.iter();
        self.id.modules = modules.map(|m| format!("{}={}", m.at, m.kind)).collect();
        self
    }

    /// The file of the first node board's flash, which not every engine lists.
    pub fn boot_flash_file(&self) -> String {
        let mut flash = Store::new("node0-flash", 0, "boot-prom");
        let module = self.modules.iter().find(|m| !m.nodes.is_empty());
        flash.at = module.map(|module| module.at.clone());
        flash.by_place = self.listed;
        place_stores(std::slice::from_mut(&mut flash), &[]);
        flash.file()
    }

    /// What the engine calls the slot machine.toml calls `name`.
    pub fn engine_slot<'a>(&'a self, name: &'a str) -> &'a str {
        let slot = self.slots().find(|slot| slot.name == name);
        slot.and_then(|slot| slot.engine_name).unwrap_or(name)
    }

    /// What machine.toml calls the slot the engine calls `name`.
    pub(crate) fn placed_slot(&self, name: &str) -> Option<&str> {
        let slot = self.slots().find(|slot| slot.engine_name == Some(name))?;
        Some(slot.name)
    }

    /// Every slot for a pipe or a board.
    pub fn slots(&self) -> impl Iterator<Item = SlotName<'_>> {
        let pipes = self.graphics.iter().flat_map(|graphics| &graphics.slots);
        let pipes = pipes.map(|slot| (&slot.name, &slot.engine_name, &slot.at));
        let boards = self.board_slots.iter();
        let boards = boards.map(|slot| (&slot.name, &slot.engine_name, &slot.at));
        pipes.chain(boards).map(|(name, engine_name, at)| SlotName {
            name,
            engine_name: engine_name.as_deref(),
            at: at.as_deref(),
        })
    }

    /// What a person calls each node board, in the guest's order.
    pub fn board_names(&self) -> Vec<String> {
        let listed = if self.listed { &self.modules[..] } else { &[] };
        (0..self.nodes as usize)
            .map(|index| board_name(listed, index))
            .collect()
    }

    /// What asks an engine for this machine.
    pub fn request(&self) -> Request {
        let listed = self.listed;
        Request {
            product: self.product.clone(),
            population: if listed {
                vec![]
            } else {
                self.cpus_per_node.clone()
            },
            processor: Some(self.processor.id.clone()),
            modules: if listed { self.modules.clone() } else { vec![] },
            cables: match listed && self.cabled {
                true => self.cables.clone(),
                false => vec![],
            },
        }
    }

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
    fn modules_have_locations_of_their_own_that_fit_their_type() {
        let machines = test_machines();
        let refused = |places: &[(&str, &str)]| {
            let module = |&(at, kind): &(&str, &str)| Module {
                at: at.into(),
                kind: kind.into(),
                nodes: vec![],
                partition: None,
            };
            let request = Request {
                product: "origin3200".into(),
                modules: places.iter().map(module).collect(),
                ..Request::default()
            };
            join(machines.find(&request).unwrap_err()).to_string()
        };
        for at in [
            "/../../victim/x",
            "",
            "001i",
            "001i00",
            "001i63",
            "001I14",
            "1i14",
        ] {
            let error = refused(&[(at, "i-brick")]);
            assert!(error.contains("is not a location"), "{at}: {error}");
        }
        for at in ["001c14", "14"] {
            let error = refused(&[(at, "i-brick")]);
            assert!(error.contains("as in 001i07"), "{at}: {error}");
        }
        let error = refused(&[("001c04", "c-brick"), ("001c04", "c-brick")]);
        assert!(error.contains("two modules are at 001c04"), "{error}");
    }

    #[test]
    fn an_engine_says_what_it_leaves_out_of_a_machine() {
        let mut machines = test_machines();
        let find = |b: &&Build| b.product == "origin2000-deskside";
        let build = machines.builds.iter().find(find).unwrap().clone();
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
        let left_out = "QEMU (Origami) does not give the machine its serial number K1";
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
            "the machine has no graphics io9; io1 takes no menet; it takes io6, io6g"
        );
    }

    fn file_of(build: &Build) -> MachineFile {
        let identity = Identity::new("08:00:69:01:02:03", Some(1));
        crate::model::Machine::from_build(build, None, Some(identity), vec![], BTreeMap::new())
            .to_file()
    }

    fn description(engine: &str, product: &str, processors: &[&str]) -> Description {
        let option = |(index, id): (usize, &&str)| {
            json!({"id": id, "default": index == 0, "cpu-type": "R9", "clock-hz": 9_000_000,
                   "cache-mib": 1, "memory": {"accepted-mib": [64], "default-mib": 64}})
        };
        let options: Vec<_> = processors.iter().enumerate().map(option).collect();
        let configuration =
            |id: &&str| json!({"machine": product, "population": [1], "processor": id});
        let configurations: Vec<_> = processors.iter().map(configuration).collect();
        let machine = json!({"name": product, "processors": options});
        let reply = json!({"machines": [machine], "configurations": configurations});
        Description::read(engine, reply).unwrap()
    }

    #[test]
    fn a_stored_processor_resolves_whatever_the_engine_calls_it() {
        let resolved = |machines: &Description, stored: &str| {
            let machine = Machine {
                product: "octane2".into(),
                nodes: vec![1],
                processor: Some(stored.into()),
                ..Default::default()
            };
            machines.build(&machine).map(|b| b.processor.id)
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
        let builds = &machines.builds;
        let labels: Vec<_> = builds.iter().map(crate::listing::build_label).collect();
        assert_eq!(
            labels,
            ["newbox, 1 CPU", "newbox, 1 CPU, R9 9 MHz, 1 MB cache"]
        );
        for build in builds {
            assert_eq!(crate::profiles::default_memory(build), 64);
            assert!(machines.configuration(&build.id).is_some());
        }
    }
    #[test]
    fn an_engine_that_could_not_be_asked_is_asked_again() {
        let mut machines = description("qemu", "newbox", &["r9-1mb"]);
        let asked = Arc::new(Mutex::new(0));
        let count = asked.clone();
        machines.ask = Some(Ask::new(move |_, request| {
            *count.lock().unwrap() += 1;
            let code = match request.population.len() {
                2 => "engine",
                _ => "population",
            };
            Err(vec![Problem::new(code, "system", "no")])
        }));
        for (nodes, times) in [(2, 2), (3, 1)] {
            *asked.lock().unwrap() = 0;
            let request = Request {
                product: "newbox".into(),
                population: vec![1; nodes],
                ..Default::default()
            };
            machines.find(&request).unwrap_err();
            machines.find(&request).unwrap_err();
            assert_eq!(*asked.lock().unwrap(), times);
        }
    }
}
