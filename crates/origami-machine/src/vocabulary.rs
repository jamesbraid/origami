//! SGI hardware in SGI's terms, loaded from `resources/vocabulary`.
//! Engine names appear only in its `engines` files.

use crate::modules::{Cable, Module};
use crate::{Build, MachineFile, Result};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Product {
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub irix: bool,
    pub installer: Option<Installer>,
    /// The machine has no PS/2 ports, so keyboard and mouse are USB.
    #[serde(default)]
    pub usb_input_only: bool,
    /// The display is part of the machine, with no graphics board to choose.
    #[serde(default)]
    pub onboard_display: bool,
    /// The graphics board a new machine gets where the engine names none.
    pub default_board: Option<String>,
    /// The flash holds no record of the processor, so another can go in.
    #[serde(default)]
    pub replaceable_processor: bool,
    /// Memory per node a new machine gets instead of the engine's default.
    /// IRIX 6.5 has little left for a user in an Origin 200's smallest fit.
    pub default_memory_mib: Option<u32>,
    /// The IRIX releases that install; empty for the ones every machine takes.
    #[serde(default)]
    pub irix_releases: Vec<String>,
    /// Which as-shipped rule applies, where it is not the product's own.
    pub model: Option<String>,
    /// The same, for a processor that makes it another model.
    #[serde(default)]
    pub processor_models: BTreeMap<String, String>,
    /// The wider product a ready-made disk is listed for, where that is not the
    /// product or its model.
    pub family: Option<String>,
    /// The system board, where a disk made for another does not boot.
    pub board: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleName {
    pub id: String,
    pub name: String,
}

/// A machine as Origami named it before a product could list its modules.
/// Released QEMUs still use these names. One whose processor is on another
/// system board says what differs from the product in installing IRIX.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Topology {
    pub name: String,
    pub product: String,
    /// Its default processor, where the product has another.
    pub processor: Option<String>,
    pub installer: Option<Installer>,
    #[serde(default)]
    pub irix_releases: Vec<String>,
    pub board: Option<String>,
    #[serde(default)]
    pub modules: Vec<Module>,
    #[serde(default)]
    pub cables: Vec<Cable>,
}

/// The disk formatter a machine's PROM boots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Installer {
    Fx64,
    Arcs,
    Ip12,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Processor {
    pub id: String,
    pub family: String,
    pub mhz: u32,
    pub cache_kib: Option<u32>,
    #[serde(default)]
    pub part_numbers: Vec<String>,
    /// Products or models a source shows it in; empty means no source.
    #[serde(default)]
    pub products: Vec<String>,
    pub source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Graphics {
    pub family: String,
    pub board: String,
    pub name: String,
    #[serde(default)]
    pub products: Vec<String>,
    #[serde(default)]
    pub part_numbers: Vec<String>,
    pub slots: Option<String>,
    /// The PROM cannot draw on it, so the machine boots on its serial line.
    #[serde(default)]
    pub no_prom_console: bool,
    /// The install add-on with the driver IRIX lacks for it.
    pub driver_addon: Option<String>,
    pub source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsFamily {
    pub id: String,
    pub name: String,
    pub source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Board {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub products: Vec<String>,
    #[serde(default)]
    pub part_numbers: Vec<String>,
    pub source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Starter {
    pub id: String,
    pub product: String,
    /// The modules it lists; empty for a standard machine.
    #[serde(default)]
    pub modules: Vec<Module>,
    /// CPUs per node of a standard machine.
    #[serde(default)]
    pub processors: Vec<u32>,
    pub processor: String,
    #[serde(default)]
    pub graphics: Vec<StarterGraphics>,
    /// The engine it is created for, where several could build it.
    pub engine: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StarterGraphics {
    pub family: String,
    pub board: String,
    pub slot: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Rule {
    pub product: String,
    /// Whether the rows below are enough to call a machine as shipped.
    pub listed: bool,
    pub max_processors: Option<u32>,
    pub memory_per: Option<MemoryPer>,
    pub min_memory_mib: Option<u32>,
    pub max_memory_mib: Option<u32>,
    pub memory_step_mib: Option<u32>,
    #[serde(default)]
    pub cpu: Vec<CpuRow>,
    #[serde(default)]
    pub graphics: Vec<GraphicsId>,
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryPer {
    System,
    Node,
    Module,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CpuRow {
    pub family: String,
    pub mhz: u32,
    /// Processors in the system, where the source says.
    pub processors: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsId {
    pub family: String,
    pub board: String,
}

/// One engine's exceptions: the names it uses that differ from ours.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exceptions {
    #[serde(default, rename = "machine")]
    pub machines: Vec<MachineName>,
    #[serde(default, rename = "processor")]
    pub processors: Vec<ProcessorName>,
    #[serde(default, rename = "graphics")]
    pub graphics: Vec<GraphicsName>,
    #[serde(default, rename = "board")]
    pub boards: Vec<BoardName>,
    #[serde(default, rename = "stand-in")]
    pub stand_ins: Vec<StandIn>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineName {
    pub product: String,
    pub profile: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessorName {
    pub id: String,
    pub name: String,
    pub products: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsName {
    pub family: String,
    pub board: String,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardName {
    pub id: String,
    pub name: String,
}

/// A part the engine may present in place of one it cannot build.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StandIn {
    /// The vocabulary id of the missing part: `family/board` for graphics.
    pub part: String,
    pub with: String,
}

/// The parts of a machine that decide whether SGI sold it.
#[derive(Clone, Copy, Debug)]
pub struct Configuration<'a> {
    pub product: &'a str,
    /// CPUs per node.
    pub population: &'a [u32],
    pub processor: &'a str,
    pub memory_per_node_mib: u32,
    /// (family, board) of each graphics board.
    pub graphics: &'a [(&'a str, &'a str)],
    pub boards: &'a [&'a str],
}

/// A label for a machine, never a reason to refuse one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shipped {
    AsShipped,
    /// Each way it exceeds what SGI sold.
    Beyond(Vec<String>),
    /// The sources cannot say either way.
    Unknown,
}

#[derive(Debug)]
pub struct Vocabulary {
    pub products: Vec<Product>,
    pub modules: Vec<ModuleName>,
    pub topologies: Vec<Topology>,
    pub processors: Vec<Processor>,
    pub families: Vec<GraphicsFamily>,
    pub graphics: Vec<Graphics>,
    pub boards: Vec<Board>,
    pub starters: Vec<Starter>,
    pub rules: Vec<Rule>,
    pub qemu: Exceptions,
    pub iris: Exceptions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Products {
    product: Vec<Product>,
    module: Vec<ModuleName>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Topologies {
    standard: BTreeMap<String, String>,
    topology: Vec<Topology>,
}

impl Topologies {
    fn all(mut self) -> Vec<Topology> {
        let standard = |(name, product)| Topology {
            name,
            product,
            ..Topology::default()
        };
        self.topology
            .extend(self.standard.into_iter().map(standard));
        self.topology
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Processors {
    processor: Vec<Processor>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphicsBoards {
    family: Vec<GraphicsFamily>,
    graphics: Vec<Graphics>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Boards {
    board: Vec<Board>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Starters {
    starter: Vec<Starter>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    rule: Vec<Rule>,
}

macro_rules! file {
    ($name:literal) => {
        (
            $name,
            include_str!(concat!("../../../resources/vocabulary/", $name)),
        )
    };
}

/// The files that must stay free of engine names, then the engines' own.
const FILES: [(&str, &str); 7] = [
    file!("products.toml"),
    file!("processors.toml"),
    file!("graphics.toml"),
    file!("boards.toml"),
    file!("starters.toml"),
    file!("shipped.toml"),
    file!("topologies.toml"),
];
const ENGINES: [(&str, &str); 2] = [file!("engines/qemu.toml"), file!("engines/iris.toml")];

fn parse<T: DeserializeOwned>((name, text): (&str, &str)) -> Result<T> {
    toml::from_str(text).map_err(|error| format!("{name}: {error}").into())
}

/// The committed vocabulary. The tests load it, so a bad file never ships.
pub fn get() -> &'static Vocabulary {
    static VOCABULARY: LazyLock<Vocabulary> =
        LazyLock::new(|| Vocabulary::load().expect("the committed vocabulary loads"));
    &VOCABULARY
}

fn unique<T: Ord + std::fmt::Debug>(what: &str, ids: impl Iterator<Item = T>) -> Result<()> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if seen.contains(&id) {
            return Err(format!("duplicate {what} {id:?}").into());
        }
        seen.insert(id);
    }
    Ok(())
}

fn require(found: bool, what: impl FnOnce() -> String) -> Result<()> {
    if found {
        Ok(())
    } else {
        Err(format!("unknown {}", what()).into())
    }
}

impl Vocabulary {
    fn load() -> Result<Self> {
        let [products, processors, graphics, boards, starters, rules, topologies] = FILES;
        let products: Products = parse(products)?;
        let [qemu, iris] = ENGINES;
        let graphics: GraphicsBoards = parse(graphics)?;
        let vocabulary = Vocabulary {
            products: products.product,
            modules: products.module,
            topologies: parse::<Topologies>(topologies)?.all(),
            processors: parse::<Processors>(processors)?.processor,
            families: graphics.family,
            graphics: graphics.graphics,
            boards: parse::<Boards>(boards)?.board,
            starters: parse::<Starters>(starters)?.starter,
            rules: parse::<Rules>(rules)?.rule,
            qemu: parse(qemu)?,
            iris: parse(iris)?,
        };
        vocabulary.validate()?;
        Ok(vocabulary)
    }

    /// Ids are unique and every reference between the files resolves.
    fn validate(&self) -> Result<()> {
        let product = |id: &str| require(self.product(id).is_some(), || format!("product {id}"));
        let module = |id: &str| {
            let known = self.modules.iter().any(|m| m.id == id);
            require(known, || format!("module {id}"))
        };
        unique("product", self.products.iter().map(|p| &p.id))?;
        unique("module", self.modules.iter().map(|m| &m.id))?;
        unique("topology", self.topologies.iter().map(|t| &t.name))?;
        unique("processor", self.processors.iter().map(|p| &p.id))?;
        unique("graphics family", self.families.iter().map(|f| &f.id))?;
        for board in &self.graphics {
            require(self.family_name(&board.family).is_some(), || {
                format!("graphics family {}", board.family)
            })?;
        }
        unique(
            "graphics board",
            self.graphics.iter().map(|g| (&g.family, &g.board)),
        )?;
        unique("option board", self.boards.iter().map(|b| &b.id))?;
        unique("starter", self.starters.iter().map(|s| &s.id))?;
        unique("rule", self.rules.iter().map(|r| &r.product))?;
        for topology in &self.topologies {
            product(&topology.product)?;
            topology.modules.iter().try_for_each(|m| module(&m.kind))?;
        }

        // A product, or a model one names.
        let named = self.products.iter();
        let named = named.flat_map(|p| p.model.iter().chain(p.processor_models.values()));
        let named: BTreeSet<&str> = named.map(String::as_str).collect();
        for model in &named {
            require(self.rules.iter().any(|r| r.product == *model), || {
                format!("rule for model {model}")
            })?;
        }
        let mut models = named;
        models.extend(self.products.iter().map(|p| p.id.as_str()));
        // A series has rules for its models only.
        let named = self
            .rules
            .iter()
            .map(|r| &r.product)
            .chain(self.processors.iter().flat_map(|p| &p.products))
            .chain(self.graphics.iter().flat_map(|g| &g.products))
            .chain(self.boards.iter().flat_map(|b| &b.products));
        for product in named {
            require(models.contains(product.as_str()), || {
                format!("product {product}")
            })?;
        }
        for rule in &self.rules {
            require(
                rule.memory_per.is_some()
                    || (rule.min_memory_mib.is_none() && rule.max_memory_mib.is_none()),
                || format!("memory unit of {}", rule.product),
            )?;
            for graphics in &rule.graphics {
                self.require_graphics(&graphics.family, &graphics.board)?;
            }
        }
        for starter in &self.starters {
            product(&starter.product)?;
            starter.modules.iter().try_for_each(|m| module(&m.kind))?;
            let sized = !starter.processors.is_empty() || !starter.modules.is_empty();
            require(sized, || {
                format!("processor count of starter {}", starter.id)
            })?;
            require(self.processor(&starter.processor).is_some(), || {
                format!("processor {}", starter.processor)
            })?;
            for graphics in &starter.graphics {
                self.require_graphics(&graphics.family, &graphics.board)?;
            }
        }
        for exceptions in [&self.qemu, &self.iris] {
            for machine in &exceptions.machines {
                product(&machine.product)?;
            }
            for processor in &exceptions.processors {
                require(self.processor(&processor.id).is_some(), || {
                    format!("processor {}", processor.id)
                })?;
                processor.products.iter().try_for_each(|id| product(id))?;
            }
            for graphics in &exceptions.graphics {
                self.require_graphics(&graphics.family, &graphics.board)?;
            }
            for board in &exceptions.boards {
                require(self.board(&board.id).is_some(), || {
                    format!("option board {}", board.id)
                })?;
            }
            for stand_in in &exceptions.stand_ins {
                for part in [&stand_in.part, &stand_in.with] {
                    let known = match part.split_once('/') {
                        Some((family, board)) => self.graphics_board(family, board).is_some(),
                        None => self.processor(part).is_some() || self.board(part).is_some(),
                    };
                    require(known, || format!("part {part}"))?;
                }
            }
        }
        Ok(())
    }

    fn require_graphics(&self, family: &str, board: &str) -> Result<()> {
        require(self.graphics_board(family, board).is_some(), || {
            format!("graphics board {family}/{board}")
        })
    }

    pub fn product(&self, id: &str) -> Option<&Product> {
        self.products.iter().find(|p| p.id == id)
    }

    /// The machine released QEMUs and machine files call `name`.
    pub fn topology(&self, name: &str) -> Option<&Topology> {
        self.topologies.iter().find(|t| t.name == name)
    }

    pub fn processor(&self, id: &str) -> Option<&Processor> {
        self.processors.iter().find(|p| p.id == id)
    }

    pub fn graphics_board(&self, family: &str, board: &str) -> Option<&Graphics> {
        self.graphics
            .iter()
            .find(|g| g.family == family && g.board == board)
    }

    pub fn board(&self, id: &str) -> Option<&Board> {
        self.boards.iter().find(|b| b.id == id)
    }

    pub fn starter(&self, id: &str) -> Option<&Starter> {
        self.starters.iter().find(|s| s.id == id)
    }

    /// The product's SGI name, or the id of a product not listed here.
    pub fn product_label<'a>(&'a self, product: &'a str) -> &'a str {
        self.product(product).map_or(product, |p| &p.name)
    }

    pub fn module_label<'a>(&'a self, kind: &'a str) -> &'a str {
        let found = self.modules.iter().find(|m| m.id == kind);
        found.map_or(kind, |m| &m.name)
    }

    /// The record of the system board `processor` is on in `product`, where it
    /// is not the product's usual one.
    fn other_board(&self, product: &str, processor: &str) -> Option<&Topology> {
        let on = |t: &&Topology| t.product == product && t.processor.as_deref() == Some(processor);
        self.topologies.iter().find(on)
    }

    /// Whether a disk listed for `machines` and made on system board `board`
    /// boots `product` with `processor`.
    pub fn takes_disk(
        &self,
        (product, processor): (&str, &str),
        machines: &[String],
        board: &str,
    ) -> bool {
        let own = self.product(product);
        let wider = own.into_iter().flat_map(|p| [&p.model, &p.family]);
        let names = wider.flatten().map(String::as_str).chain([product]);
        let listed = |name: &str| machines.iter().any(|m| m.eq_ignore_ascii_case(name));
        let other = self.other_board(product, processor);
        let made_on = other.and_then(|other| other.board.as_deref());
        let made_on = made_on.or(own.and_then(|p| p.board.as_deref()));
        names.into_iter().any(listed) && made_on.is_none_or(|own| own == board)
    }

    /// Our id for the processor an engine or a stored machine calls `name` on
    /// `product`; `name` itself where no exception lists it.
    pub fn processor_id<'a>(&'a self, name: &'a str, product: &str) -> &'a str {
        [&self.qemu, &self.iris]
            .into_iter()
            .flat_map(|engine| &engine.processors)
            .find(|p| p.name == name && p.products.iter().any(|id| id == product))
            .map_or(name, |p| &p.id)
    }

    /// Such as `R12000 270 MHz, 4 MB cache`.
    pub fn processor_name(&self, id: &str) -> Option<String> {
        let p = self.processor(id)?;
        let cache = match p.cache_kib {
            None | Some(0) => String::new(),
            Some(kib) if kib % 1024 == 0 => format!(", {} MB cache", kib / 1024),
            Some(kib) => format!(", {kib} KB cache"),
        };
        Some(format!("{} {} MHz{cache}", p.family, p.mhz))
    }

    pub fn graphics_name(&self, family: &str, board: &str) -> Option<&str> {
        self.graphics_board(family, board).map(|g| g.name.as_str())
    }

    pub fn family_name(&self, id: &str) -> Option<&str> {
        let family = self.families.iter().find(|f| f.id == id)?;
        Some(&family.name)
    }

    pub fn board_name(&self, id: &str) -> Option<&str> {
        self.board(id).map(|b| b.name.as_str())
    }

    pub fn runs_irix(&self, product: &str) -> bool {
        self.product(product).is_none_or(|p| p.irix)
    }

    /// The disk formatter and the PROM's "Remote Directory" choice.
    pub fn installer_for(&self, product: &str, processor: &str) -> (&'static str, &'static str) {
        let other = self.other_board(product, processor);
        let installer = other.and_then(|other| other.installer);
        match installer.or(self.product(product).and_then(|p| p.installer)) {
            Some(Installer::Ip12) => ("fx.IP12", "2"),
            Some(Installer::Arcs) => ("fx.ARCS", "2"),
            Some(Installer::Fx64) | None => ("fx.64", "1"),
        }
    }

    pub fn usb_input_only(&self, product: &str) -> bool {
        self.product(product).is_some_and(|p| p.usb_input_only)
    }

    pub fn default_board(&self, product: &str) -> Option<&str> {
        self.product(product)?.default_board.as_deref()
    }

    pub fn onboard_display(&self, product: &str) -> bool {
        self.product(product).is_some_and(|p| p.onboard_display)
    }

    pub fn replaceable_processor(&self, product: &str) -> bool {
        self.product(product)
            .is_some_and(|p| p.replaceable_processor)
    }

    pub fn default_memory_mib(&self, product: &str) -> Option<u32> {
        self.product(product)?.default_memory_mib
    }

    /// The IRIX releases `product` with `processor` is limited to, if it is.
    pub fn irix_releases(&self, product: &str, processor: &str) -> Option<&[String]> {
        let other = self.other_board(product, processor);
        let own = self.product(product).map(|p| &p.irix_releases);
        let mut limits = other
            .map(|other| &other.irix_releases)
            .into_iter()
            .chain(own);
        limits
            .find(|releases| !releases.is_empty())
            .map(Vec::as_slice)
    }

    /// The names engine `id` uses that differ from ours.
    pub fn exceptions(&self, id: &str) -> Option<&Exceptions> {
        match id {
            "qemu" => Some(&self.qemu),
            "iris" => Some(&self.iris),
            _ => None,
        }
    }

    /// [`shipped`](Self::shipped) for the machine in `file`, resolved to `build`.
    pub fn shipped_machine(&self, build: &Build, file: &MachineFile) -> Result<Shipped> {
        let pipes = file.pipe.iter();
        let graphics: Vec<_> = pipes.map(|p| (&*p.family, &*p.product)).collect();
        let boards: Vec<_> = file.board.iter().map(|b| &*b.board).collect();
        Ok(self.shipped(&Configuration {
            product: &build.product,
            population: &build.cpus_per_node,
            processor: self.processor_id(&build.processor.id, &build.product),
            memory_per_node_mib: crate::memory_mib(&file.machine)?,
            graphics: &graphics,
            boards: &boards,
        }))
    }

    /// Whether SGI sold `machine`. Only an exceeded maximum is Beyond: the part
    /// lists are samples, so a part they lack for this product is Unknown.
    pub fn shipped(&self, machine: &Configuration<'_>) -> Shipped {
        let Some(product) = self.product(machine.product) else {
            return Shipped::Unknown;
        };
        let model = product.processor_models.get(machine.processor);
        let model = model.or(product.model.as_ref()).unwrap_or(&product.id);
        let Some(rule) = self.rules.iter().find(|r| r.product == *model) else {
            return Shipped::Unknown;
        };
        let label = &product.name;
        let mut beyond = vec![];
        let mut unknown = !rule.listed;

        let processors: u32 = machine.population.iter().sum();
        if let Some(max) = rule.max_processors.filter(|&max| processors > max) {
            beyond.push(format!(
                "{processors} processors; {label} took at most {max}"
            ));
        }

        let memory = match rule.memory_per {
            Some(MemoryPer::System) => {
                u64::from(machine.memory_per_node_mib) * machine.population.len() as u64
            }
            _ => u64::from(machine.memory_per_node_mib),
        };
        match rule.max_memory_mib {
            Some(max) if memory > u64::from(max) => beyond.push(format!(
                "{memory} MiB of memory; {label} took at most {max} MiB"
            )),
            Some(_) => {
                unknown |= rule.min_memory_mib.is_some_and(|min| memory < min.into())
                    || rule
                        .memory_step_mib
                        .is_some_and(|step| memory % u64::from(step) != 0);
            }
            None => unknown = true,
        }

        let processor = self.processor(machine.processor);
        unknown |= !processor.is_some_and(|p| {
            rule.cpu.iter().any(|row| {
                row.family == p.family
                    && row.mhz == p.mhz
                    && row.processors.is_none_or(|n| n == processors)
            })
        });
        unknown |= machine.graphics.iter().any(|&(family, board)| {
            !rule
                .graphics
                .iter()
                .any(|g| g.family == family && g.board == board)
        });
        unknown |= machine.boards.iter().any(|id| {
            !self
                .board(id)
                .is_some_and(|b| b.products.iter().any(|p| p == model))
        });

        match (beyond.is_empty(), unknown) {
            (false, _) => Shipped::Beyond(beyond),
            (true, true) => Shipped::Unknown,
            (true, false) => Shipped::AsShipped,
        }
    }
}

impl Exceptions {
    pub fn profile<'a>(&'a self, product: &'a str) -> &'a str {
        self.machines
            .iter()
            .find(|m| m.product == product)
            .map_or(product, |m| &m.profile)
    }

    pub fn graphics_name<'a>(&'a self, family: &str, board: &'a str) -> &'a str {
        self.graphics
            .iter()
            .find(|g| g.family == family && g.board == board)
            .map_or(board, |g| &g.name)
    }

    pub fn board_name<'a>(&'a self, id: &'a str) -> &'a str {
        self.boards
            .iter()
            .find(|b| b.id == id)
            .map_or(id, |b| &b.name)
    }

    /// Our id for the board the engine calls `name`.
    pub fn board_id<'a>(&'a self, name: &'a str) -> &'a str {
        self.boards
            .iter()
            .find(|b| b.name == name)
            .map_or(name, |b| &b.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn fixture() -> Value {
        let text = include_str!("../../../tests/fixtures/describe-mips64.json");
        serde_json::from_str(text).unwrap()
    }

    fn text(value: &Value) -> &str {
        value.as_str().unwrap()
    }

    fn items(value: &Value) -> &[Value] {
        value.as_array().map_or(&[], Vec::as_slice)
    }

    #[test]
    fn every_fixture_machine_is_covered() {
        let v = get();
        let fixture = fixture();
        for machine in items(&fixture["machines"]) {
            let product = text(&machine["name"]);
            assert!(v.product(product).is_some(), "{product}");
            for processor in items(&machine["processors"]) {
                let id = v.processor_id(text(&processor["id"]), product);
                let ours = v.processor(id).unwrap_or_else(|| panic!("{id}"));
                assert_eq!(
                    u64::from(ours.mhz) * 1_000_000,
                    processor["clock-hz"].as_u64().unwrap(),
                    "{id}"
                );
                assert_eq!(
                    u64::from(ours.cache_kib.unwrap_or(0)),
                    processor["cache-mib"].as_u64().unwrap() * 1024,
                    "{id}"
                );
            }
        }
        for module in items(&fixture["modules"]) {
            let kind = text(&module["name"]);
            assert!(v.modules.iter().any(|m| m.id == kind), "{kind}");
        }
        for configuration in items(&fixture["configurations"]) {
            for slot in items(&configuration["graphics"]["slots"]) {
                for family in items(&slot["families"]) {
                    for product in items(&family["products"]) {
                        let (family, board) = (text(&family["family"]), text(&product["product"]));
                        assert!(v.graphics_name(family, board).is_some(), "{family}/{board}");
                    }
                }
            }
        }
    }

    #[test]
    fn product_policy_matches_today() {
        let v = get();
        for product in &v.products {
            let id = product.id.as_str();
            let other = ["prism", "magnum"].contains(&id) || id.starts_with("altix");
            assert_eq!(v.runs_irix(id), !other, "{id}");
            let old = ["indy", "indigo", "indigo2", "indigo2-ip28"].contains(&id);
            let arcs = old || ["o2", "o2plus"].contains(&id);
            let want = if arcs {
                ("fx.ARCS", "2")
            } else {
                ("fx.64", "1")
            };
            assert_eq!(v.installer_for(id, ""), want, "{id}");
            let sn1 = ["origin3", "onyx3"].iter().any(|name| id.starts_with(name));
            let bricks = sn1 && !["origin300", "origin350", "onyx350"].contains(&id);
            assert_eq!(v.usb_input_only(id), bricks, "{id}");
            let memory = (id == "origin200").then_some(256);
            assert_eq!(v.default_memory_mib(id), memory, "{id}");
            assert_eq!(v.irix_releases(id, "").is_some(), old, "{id}");
        }
    }

    #[test]
    fn an_indigo_installs_what_its_processor_board_runs() {
        let v = get();
        let installs = |processor: &str| {
            let takes = |board| v.takes_disk(("indigo", processor), &["indigo".into()], board);
            let releases = v.irix_releases("indigo", processor).unwrap().join(" ");
            let boards = [takes("ip12"), takes("ip20")];
            (v.installer_for("indigo", processor).0, releases, boards)
        };
        let ip12 = installs("r3000a-33-0m");
        assert_eq!(ip12, ("fx.IP12", "5.3".into(), [true, false]));
        let ip20 = installs("r4000-100-1m");
        assert_eq!(ip20, ("fx.ARCS", "6.2 5.3".into(), [false, true]));
    }

    #[test]
    fn a_disk_for_another_system_board_is_not_taken() {
        let v = get();
        let takes = |product: &str, listed: &str, board: &str| {
            v.takes_disk((product, ""), &[listed.into()], board)
        };
        assert!(takes("indigo2", "indigo2", "ip22") && !takes("indigo2", "indigo2", "ip28"));
        assert!(takes("indigo2-ip28", "indigo2", "ip28"));
        assert!(!takes("indigo2-ip28", "indigo2", "ip22"));
        assert!(takes("octane", "octane", "ip30") && !takes("octane", "indy", "ip30"));
        assert!(takes("origin2000-rack", "origin2000", "ip27"));
        assert!(takes("origin3400", "origin3000", "ip35"));
    }

    #[test]
    fn processor_and_board_names() {
        let v = get();
        let name = |id| v.processor_name(id).unwrap();
        assert_eq!(name("r12000-270mhz-4mb"), "R12000 270 MHz, 4 MB cache");
        assert_eq!(name("r4600-133mhz-512kb"), "R4600 133 MHz, 512 KB cache");
        assert_eq!(name("r4000-100mhz"), "R4000 100 MHz");
        assert_eq!(v.graphics_name("mgras", "si"), Some("Solid IMPACT (SI)"));
        assert_eq!(v.graphics_name("odyssey", "v12"), Some("VPro V12"));
        assert!(v.board_name("menet").is_some());
        assert_eq!(v.qemu.board_name("pci-scsi-53c810"), "lsi53c810");
        assert_eq!(v.processor_name("cpu0"), None);
    }

    fn octane() -> Configuration<'static> {
        Configuration {
            product: "octane",
            population: &[2],
            processor: "r10000-195mhz-1mb",
            memory_per_node_mib: 512,
            graphics: &[("mgras", "si")],
            boards: &[],
        }
    }

    fn beyond(machine: Configuration<'_>) -> Vec<String> {
        match get().shipped(&machine) {
            Shipped::Beyond(reasons) => reasons,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_listed_configuration_is_as_shipped() {
        let v = get();
        assert_eq!(v.shipped(&octane()), Shipped::AsShipped);
        let o3200 = Configuration {
            product: "origin3200",
            population: &[4, 4],
            processor: "r12000-400mhz-8mb",
            memory_per_node_mib: 512,
            graphics: &[],
            boards: &[],
        };
        assert_eq!(v.shipped(&o3200), Shipped::AsShipped);
    }

    #[test]
    fn exceeded_maximums_are_beyond() {
        let reasons = beyond(Configuration {
            memory_per_node_mib: 4096,
            population: &[2, 2],
            ..octane()
        });
        assert_eq!(reasons.len(), 2, "{reasons:?}");
    }

    #[test]
    fn what_the_sources_leave_open_is_unknown() {
        let v = get();
        for machine in [
            // Parts the sources list only for other products.
            Configuration {
                product: "origin2000-rack",
                processor: "r10000-180mhz-1mb",
                ..octane()
            },
            Configuration {
                product: "octane2",
                graphics: &[],
                ..octane()
            },
            // A part with no sourced product list.
            Configuration {
                graphics: &[("psitech", "rad4")],
                ..octane()
            },
            // Listed for the product, in no shipped row.
            Configuration {
                graphics: &[("odyssey", "v12")],
                ..octane()
            },
            Configuration {
                memory_per_node_mib: 100,
                ..octane()
            },
            Configuration {
                boards: &["pci-cage"],
                ..octane()
            },
            Configuration {
                processor: "unlisted",
                ..octane()
            },
            Configuration {
                product: "unlisted",
                ..octane()
            },
            // No memory limit sourced.
            Configuration {
                product: "indy",
                population: &[1],
                processor: "r4400-150mhz",
                graphics: &[],
                ..octane()
            },
            Configuration {
                product: "magnum",
                ..octane()
            },
        ] {
            assert_eq!(v.shipped(&machine), Shipped::Unknown, "{machine:?}");
        }
    }

    #[test]
    fn a_broken_reference_is_refused() {
        let mut v = Vocabulary::load().unwrap();
        v.starters[0].processor = "vax".into();
        assert!(v.validate().unwrap_err().to_string().contains("vax"));
    }

    /// The names in `qemu` that no QEMU this Origami drives has.
    fn stale(qemu: &Exceptions) -> Vec<String> {
        let new = fixture();
        let named =
            |list: &Value, key: &str, name: &str| items(list).iter().any(|i| i[key] == *name);
        let mut stale = vec![];
        for p in &qemu.processors {
            for product in &p.products {
                let machines = items(&new["machines"]);
                let machine = machines.iter().find(|m| m["name"] == product[..]);
                // Released QEMUs call an Octane's one processor `cpu0`.
                let old = p.name == "cpu0" && product.starts_with("octane");
                if !old && !machine.is_some_and(|m| named(&m["processors"], "id", &p.name)) {
                    stale.push(format!("{} on {product}", p.name));
                }
            }
        }
        for board in &qemu.boards {
            let known = items(&new["configurations"])
                .iter()
                .flat_map(|c| items(&c["board-slots"]))
                .any(|slot| named(&slot["products"], "product", &board.name));
            if !known {
                stale.push(board.name.clone());
            }
        }
        stale
    }

    #[test]
    fn a_stale_exception_is_found() {
        let v = get();
        assert_eq!(stale(&v.qemu), Vec::<String>::new());
        let planted: Exceptions = toml::from_str(
            r#"
            [[processor]]
            id = "r10000-195mhz-1mb"
            name = "cpu0"
            products = ["fuel"]
            [[board]]
            id = "pci-scsi-53c810"
            name = "gone"
            "#,
        )
        .unwrap();
        assert_eq!(stale(&planted), ["cpu0 on fuel", "gone"]);
    }

    /// The device, bus, property and address names an engine uses.
    fn engine_names() -> BTreeSet<String> {
        fn walk(value: &Value, key: &str, names: &mut BTreeSet<String>) {
            match value {
                Value::Object(map) => {
                    for (k, v) in map {
                        if k == "machine-options" {
                            names.extend(v.as_object().into_iter().flatten().map(|o| o.0.clone()));
                        }
                        walk(v, k, names);
                    }
                }
                Value::Array(list) => {
                    for v in list {
                        if key == "properties" {
                            names.extend(v["name"].as_str().map(str::to_owned));
                        }
                        walk(v, key, names);
                    }
                }
                Value::String(s) => {
                    let named = [
                        "device",
                        "gpu-property",
                        "bus",
                        "nic-model",
                        "nic-mac-option",
                        "machine-property",
                        "property",
                        "default-address",
                    ];
                    if named.contains(&key) {
                        names.insert(s.clone());
                    }
                }
                _ => {}
            }
        }
        let mut names = BTreeSet::new();
        walk(&fixture(), "", &mut names);
        // A property of an option board, and a word the files use themselves.
        names.remove("slots");
        // Devices and buses no fixture spells.
        names.extend(
            [
                "lsi53c810",
                "sgi-o2-1600sw-flat-panel-adapter",
                "sgi-octane-pci-cage",
                "sgi-pci-shoehorn",
                "sgi-pci-carrier",
                "sgi-pci-expansion",
                "sgi-xio-baseio",
                "mace.0",
            ]
            .map(str::to_owned),
        );
        names
    }

    fn engine_names_in(text: &str, names: &BTreeSet<String>) -> Vec<String> {
        let value: toml::Table = toml::from_str(text).unwrap();
        let value = serde_json::to_value(value).unwrap();
        let mut found = vec![];
        let mut pending = vec![&value];
        let mut words = vec![];
        while let Some(value) = pending.pop() {
            match value {
                Value::Object(map) => {
                    words.extend(map.keys().map(String::as_str));
                    pending.extend(map.values());
                }
                Value::Array(list) => pending.extend(list),
                Value::String(s) => words.extend(s.split([' ', ',', ';', '(', ')'])),
                _ => {}
            }
        }
        for word in words {
            let word = word.trim_end_matches(['.', ':']);
            if names.contains(word) || word.starts_with("0x") {
                found.push(word.to_string());
            }
        }
        found
    }

    #[test]
    fn a_product_with_a_display_on_its_main_board_needs_no_graphics() {
        for product in ["o2", "o2plus", "magnum"] {
            assert!(get().onboard_display(product), "{product}");
        }
        for product in ["origin200", "octane2", ""] {
            assert!(!get().onboard_display(product), "{product}");
        }
    }

    #[test]
    fn boundary() {
        let names = engine_names();
        for name in ["sgi-odyssey", "scsi.0", "password-clear-input", "x-gpu"] {
            assert!(names.contains(name), "{name}");
        }
        let planted = "[[a]]\nnote = \"at 0x1f, on sgi-odyssey.\"\nx-gpu = 1\n";
        assert_eq!(engine_names_in(planted, &names).len(), 3);
        for (file, content) in FILES {
            assert_eq!(
                engine_names_in(content, &names),
                Vec::<String>::new(),
                "{file}"
            );
        }
    }
}
