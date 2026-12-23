//! SGI hardware in SGI's terms, loaded from `resources/vocabulary`.
//! Engine names appear only in its `engines` files.

use crate::{Build, MachineFile, Result};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::LazyLock;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Product {
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub irix: bool,
    #[serde(default)]
    pub installer: Installer,
    /// The machine has no PS/2 ports, so keyboard and mouse are USB.
    #[serde(default)]
    pub usb_input_only: bool,
    /// The display is part of the machine, with no graphics board to choose.
    #[serde(default)]
    pub onboard_display: bool,
    /// Memory per node a new machine gets instead of the engine's default.
    /// IRIX 6.5 has little left for a user in an Origin 200's smallest fit.
    pub default_memory_mib: Option<u32>,
    /// The IRIX releases that install; empty for the ones every machine takes.
    #[serde(default)]
    pub irix_releases: Vec<String>,
    /// The first is the default.
    #[serde(rename = "arrangement")]
    pub arrangements: Vec<Arrangement>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Arrangement {
    pub id: String,
    /// The name listings show; the id where there is none.
    pub name: Option<String>,
    /// The name a picker shows, where another arrangement has the same `name`.
    pub picker_name: Option<String>,
    /// The product label, where the arrangement is a model of its own.
    pub label: Option<String>,
    /// Which as-shipped rule applies, where it is not the product's.
    pub model: Option<String>,
    /// The system board, where the product's arrangements need different disks.
    pub board: Option<String>,
    #[serde(default)]
    pub modules: Vec<Module>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    pub kind: String,
    /// Absent where it follows the number of nodes.
    pub count: Option<u32>,
}

/// The disk formatter a product's PROM boots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Installer {
    #[default]
    Fx64,
    Arcs,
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
    pub arrangement: String,
    /// CPUs per node.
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
    #[serde(default, rename = "input")]
    pub inputs: Vec<Input>,
    #[serde(default, rename = "stand-in")]
    pub stand_ins: Vec<StandIn>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineName {
    pub arrangement: String,
    pub profile: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessorName {
    pub id: String,
    pub name: String,
    pub arrangements: Vec<String>,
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

/// A machine input a starter sets on this engine.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub starter: String,
    pub name: String,
    pub value: String,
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
    /// None for the product's default.
    pub arrangement: Option<&'a str>,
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
const FILES: [(&str, &str); 6] = [
    file!("products.toml"),
    file!("processors.toml"),
    file!("graphics.toml"),
    file!("boards.toml"),
    file!("starters.toml"),
    file!("shipped.toml"),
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
        let [products, processors, graphics, boards, starters, rules] = FILES;
        let [qemu, iris] = ENGINES;
        let graphics: GraphicsBoards = parse(graphics)?;
        let vocabulary = Vocabulary {
            products: parse::<Products>(products)?.product,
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
        let arrangements = || self.products.iter().flat_map(|p| &p.arrangements);
        unique("product", self.products.iter().map(|p| &p.id))?;
        unique("arrangement", arrangements().map(|a| &a.id))?;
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
        for product in &self.products {
            require(!product.arrangements.is_empty(), || {
                format!("arrangement of {}", product.id)
            })?;
        }

        // A product, or a model an arrangement names.
        let models: BTreeSet<&str> = self
            .products
            .iter()
            .map(|p| p.id.as_str())
            .chain(arrangements().filter_map(|a| a.model.as_deref()))
            .collect();
        for model in arrangements().filter_map(|a| a.model.as_deref()) {
            require(self.rules.iter().any(|r| r.product == model), || {
                format!("rule for model {model}")
            })?;
        }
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
            let product = self.product(&starter.product);
            require(
                product.is_some_and(|p| p.arrangements.iter().any(|a| a.id == starter.arrangement)),
                || format!("arrangement of starter {}", starter.id),
            )?;
            require(!starter.processors.is_empty(), || {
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
            let arrangement = |id: &str| {
                require(arrangements().any(|a| a.id == id), || {
                    format!("arrangement {id}")
                })
            };
            for machine in &exceptions.machines {
                arrangement(&machine.arrangement)?;
            }
            for processor in &exceptions.processors {
                require(self.processor(&processor.id).is_some(), || {
                    format!("processor {}", processor.id)
                })?;
                for id in &processor.arrangements {
                    arrangement(id)?;
                }
            }
            for graphics in &exceptions.graphics {
                self.require_graphics(&graphics.family, &graphics.board)?;
            }
            for board in &exceptions.boards {
                require(self.board(&board.id).is_some(), || {
                    format!("option board {}", board.id)
                })?;
            }
            for input in &exceptions.inputs {
                require(self.starter(&input.starter).is_some(), || {
                    format!("starter {}", input.starter)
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

    /// The arrangement of `product` named `id`, or its default.
    pub fn arrangement(&self, product: &str, id: Option<&str>) -> Option<&Arrangement> {
        let mut all = self.product(product)?.arrangements.iter();
        match id {
            Some(id) => all.find(|a| a.id == id),
            None => all.next(),
        }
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
    pub fn product_label<'a>(&'a self, product: &'a str, arrangement: Option<&str>) -> &'a str {
        let Some(found) = self.product(product) else {
            return product;
        };
        arrangement
            .and_then(|id| self.arrangement(product, Some(id)))
            .and_then(|a| a.label.as_deref())
            .unwrap_or(&found.name)
    }

    /// The name listings show for an arrangement, or its id.
    pub fn arrangement_label<'a>(&'a self, arrangement: &'a str) -> &'a str {
        self.any_arrangement(arrangement)
            .and_then(|a| a.name.as_deref())
            .unwrap_or(arrangement)
    }

    /// The name that tells an arrangement from every other in a picker.
    pub fn picker_label<'a>(&'a self, arrangement: &'a str) -> &'a str {
        self.any_arrangement(arrangement)
            .and_then(|a| a.picker_name.as_deref())
            .unwrap_or_else(|| self.arrangement_label(arrangement))
    }

    fn any_arrangement(&self, id: &str) -> Option<&Arrangement> {
        self.products
            .iter()
            .flat_map(|p| &p.arrangements)
            .find(|a| a.id == id)
    }

    /// Whether a disk made for system board `board` boots an arrangement of
    /// `product`.
    pub fn takes_disks_of(&self, product: &str, arrangement: &str, board: &str) -> bool {
        self.arrangement(product, Some(arrangement))
            .and_then(|a| a.board.as_deref())
            .is_none_or(|own| own == board)
    }

    /// Our id for the processor an engine or a stored machine calls `name` on
    /// `arrangement`; `name` itself where no exception lists it.
    pub fn processor_id<'a>(&'a self, name: &'a str, arrangement: &str) -> &'a str {
        [&self.qemu, &self.iris]
            .into_iter()
            .flat_map(|engine| &engine.processors)
            .find(|p| p.name == name && p.arrangements.iter().any(|a| a == arrangement))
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
    pub fn installer_for(&self, product: &str) -> (&'static str, &'static str) {
        match self.product(product).map(|p| p.installer) {
            Some(Installer::Arcs) => ("fx.ARCS", "2"),
            _ => ("fx.64", "1"),
        }
    }

    pub fn usb_input_only(&self, product: &str) -> bool {
        self.product(product).is_some_and(|p| p.usb_input_only)
    }

    pub fn onboard_display(&self, product: &str) -> bool {
        self.product(product).is_some_and(|p| p.onboard_display)
    }

    pub fn default_memory_mib(&self, product: &str) -> Option<u32> {
        self.product(product)?.default_memory_mib
    }

    /// The IRIX releases `product` is limited to, if it is.
    pub fn irix_releases(&self, product: &str) -> Option<&[String]> {
        self.product(product)
            .map(|p| p.irix_releases.as_slice())
            .filter(|releases| !releases.is_empty())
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
            arrangement: Some(&build.topology),
            population: &build.cpus_per_node,
            processor: self.processor_id(&build.processor.id, &build.topology),
            memory_per_node_mib: crate::memory_mib(&file.machine)?,
            graphics: &graphics,
            boards: &boards,
        }))
    }

    /// Whether SGI sold `machine`. Only an exceeded maximum is Beyond: the part
    /// lists are samples, so a part they lack for this product is Unknown.
    pub fn shipped(&self, machine: &Configuration<'_>) -> Shipped {
        let Some(arrangement) = self.arrangement(machine.product, machine.arrangement) else {
            return Shipped::Unknown;
        };
        let model = arrangement.model.as_deref().unwrap_or(machine.product);
        let Some(rule) = self.rules.iter().find(|r| r.product == model) else {
            return Shipped::Unknown;
        };
        let label = self.product_label(machine.product, Some(&arrangement.id));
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
    pub fn profile<'a>(&'a self, arrangement: &'a str) -> &'a str {
        self.machines
            .iter()
            .find(|m| m.arrangement == arrangement)
            .map_or(arrangement, |m| &m.profile)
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

    /// The inputs a starter sets on this engine, as (name, value).
    pub fn inputs<'a>(&'a self, starter: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.inputs
            .iter()
            .filter(move |i| i.starter == starter)
            .map(|i| (i.name.as_str(), i.value.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/sgi-machines.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).unwrap()
    }

    fn schema_4() -> Value {
        let text = include_str!("../../../tests/fixtures/describe-mips64.json");
        serde_json::from_str(text).unwrap()
    }

    fn text(value: &Value) -> &str {
        value.as_str().unwrap()
    }

    fn items(value: &Value) -> &[Value] {
        value.as_array().map_or(&[], Vec::as_slice)
    }

    /// Product, arrangement, product label and arrangement name: every QEMU
    /// topology and the machines only iris runs.
    #[rustfmt::skip]
    const LABELS: &[(&str, &str, &str, &str)] = &[
        ("indy", "indy", "Indy", "Indy"),
        ("indigo", "indigo-ip20", "IRIS Indigo (R4000)", "IRIS Indigo (R4000)"),
        ("indigo", "indigo-ip12", "IRIS Indigo (R3000)", "IRIS Indigo (R3000)"),
        ("indigo2", "indigo2", "Indigo2", "Indigo2"),
        ("indigo2", "indigo2_ip28", "Indigo2", "Indigo2 IP28"),
        ("o2", "o2", "O2", "O2"),
        ("o2plus", "o2plus", "O2+", "O2+"),
        ("octane", "octane", "Octane", "Octane"),
        ("octane2", "octane2", "Octane2", "Octane2"),
        ("fuel", "fuel", "Fuel", "Fuel"),
        ("tezro", "tezro-ip53", "Tezro", "Tezro"),
        ("tezro", "tezro-ip59", "Tezro", "Tezro IP59"),
        ("tezro", "tezro-one-processor", "Tezro", "Tezro"),
        ("tezro", "tezro-rack-ip53", "Tezro", "Tezro rack"),
        ("tezro", "tezro-rack-ip59", "Tezro", "Tezro rack IP59"),
        ("origin200", "origin200", "Origin 200", "Origin 200"),
        ("origin200", "origin200-dual", "Origin 200", "Origin 200 dual"),
        ("origin200", "origin200-gigachannel", "Origin 200", "Origin 200"),
        ("origin200", "origin200-gigachannel-loopback", "Origin 200", "origin200-gigachannel-loopback"),
        ("origin2000", "origin2000-deskside", "Origin 2000", "Origin 2000 deskside"),
        ("origin2000", "origin2000-rack", "Origin 2000", "Origin 2000 rack"),
        ("onyx2", "onyx2-deskside", "Onyx2", "Onyx2 deskside"),
        ("onyx2", "onyx2-rack", "Onyx2", "Onyx2 rack"),
        ("origin300", "origin300", "Origin 300", "Origin 300"),
        ("origin300", "origin300-numalink-pci-expansion", "Origin 300", "Origin 300 NUMAlink PCI expansion"),
        ("origin300", "origin300-pci-expansion", "Origin 300", "Origin 300 PCI expansion"),
        ("origin300", "origin300-two-chassis", "Origin 300", "origin300-two-chassis"),
        ("origin350", "origin350-ip53", "Origin 350", "Origin 350"),
        ("origin350", "origin350-ip59", "Origin 350", "Origin 350 IP59"),
        ("onyx350", "onyx350-ip53", "Onyx 350", "Onyx 350"),
        ("onyx350", "onyx350-ip59", "Onyx 350", "Onyx 350 IP59"),
        ("origin3000", "origin3200", "Origin 3200", "Origin 3200"),
        ("origin3000", "onyx3000", "Onyx 3000", "Onyx 3000"),
        ("origin3000", "onyx3400-ir", "Onyx 3400", "Onyx 3400"),
        ("origin3000", "origin3200-two-ibricks", "Origin 3200", "origin3200-two-ibricks"),
        ("origin3000", "origin3200-with-ixbrick", "Origin 3200", "origin3200-with-ixbrick"),
        ("origin3000", "origin3200-with-pbrick", "Origin 3200", "origin3200-with-pbrick"),
        ("origin3000", "origin3200-with-pxbrick", "Origin 3200", "origin3200-with-pxbrick"),
        ("origin3000", "origin3200-xbrick", "Origin 3200", "origin3200-xbrick"),
        ("origin3000", "origin3400", "Origin 3400", "Origin 3400"),
        ("origin3000", "origin3400-two-partitions", "Origin 3400", "origin3400-two-partitions"),
        ("origin3000", "origin3400-two-routers", "Origin 3400", "origin3400-two-routers"),
        ("origin3000", "origin3800", "Origin 3800", "origin3800"),
        ("origin3000", "origin3800-64p", "Origin 3800", "origin3800-64p"),
        ("origin3000", "origin3800-128p", "Origin 3800", "origin3800-128p"),
        ("origin3000", "origin3800-256p", "Origin 3800", "origin3800-256p"),
        ("origin3000", "origin3800-288p", "Origin 3800", "origin3800-288p"),
        ("origin3000", "origin3800-320p", "Origin 3800", "origin3800-320p"),
        ("origin3000", "origin3800-352p", "Origin 3800", "origin3800-352p"),
        ("origin3000", "origin3800-384p", "Origin 3800", "origin3800-384p"),
        ("origin3000", "origin3800-416p", "Origin 3800", "origin3800-416p"),
        ("origin3000", "origin3800-448p", "Origin 3800", "origin3800-448p"),
        ("origin3000", "origin3800-480p", "Origin 3800", "origin3800-480p"),
        ("origin3000", "origin3800-512p", "Origin 3800", "origin3800-512p"),
        ("origin3000", "origin3800-high-bandwidth", "Origin 3800", "origin3800-high-bandwidth"),
        ("origin3000", "origin3900-4cx", "Origin 3900", "origin3900-4cx"),
        ("origin3000", "origin3900-6cx", "Origin 3900", "origin3900-6cx"),
        ("origin3000", "origin3900-8cx", "Origin 3900", "origin3900-8cx"),
        ("origin3000", "origin3900-10cx", "Origin 3900", "origin3900-10cx"),
        ("origin3000", "origin3900-12cx", "Origin 3900", "origin3900-12cx"),
        ("origin3000", "origin3900-14cx", "Origin 3900", "origin3900-14cx"),
        ("origin3000", "origin3900-16cx", "Origin 3900", "origin3900-16cx"),
        ("origin3000", "origin3900-18cx", "Origin 3900", "origin3900-18cx"),
        ("origin3000", "origin3900-20cx", "Origin 3900", "origin3900-20cx"),
        ("origin3000", "origin3900-22cx", "Origin 3900", "origin3900-22cx"),
        ("origin3000", "origin3900-24cx", "Origin 3900", "origin3900-24cx"),
        ("origin3000", "origin3900-26cx", "Origin 3900", "origin3900-26cx"),
        ("origin3000", "origin3900-28cx", "Origin 3900", "origin3900-28cx"),
        ("origin3000", "origin3900-30cx", "Origin 3900", "origin3900-30cx"),
        ("origin3000", "origin3900-32cx", "Origin 3900", "origin3900-32cx"),
        ("origin3000", "origin3900-ip53", "Origin 3900", "Origin 3900"),
        ("origin3000", "origin3900-ip59", "Origin 3900", "Origin 3900 IP59"),
        ("origin3000", "origin3900-memory-node", "Origin 3900", "origin3900-memory-node"),
        ("origin3000", "origin3900-with-ixbrick", "Origin 3900", "origin3900-with-ixbrick"),
        ("onyx4", "onyx4", "Onyx 4", "Onyx 4"),
        ("onyx4", "onyx4-g2", "Onyx 4", "onyx4-g2"),
        ("altix330", "altix330", "Altix 330", "altix330"),
        ("altix350", "altix350", "Altix 350", "altix350"),
        ("altix350", "altix350-dual-plane", "Altix 350", "altix350-dual-plane"),
        ("altix350", "altix350-ring", "Altix 350", "altix350-ring"),
        ("altix350", "altix350-single-plane", "Altix 350", "altix350-single-plane"),
        ("altix3000", "altix3300", "Altix 3000", "altix3300"),
        ("prism", "prism-power", "Prism", "prism-power"),
        ("magnum", "magnum", "MIPS Magnum", "MIPS Magnum"),
    ];

    #[test]
    fn labels_are_the_ones_shown_today() {
        let v = get();
        for &(product, arrangement, label, name) in LABELS {
            assert_eq!(
                v.product_label(product, Some(arrangement)),
                label,
                "{arrangement}"
            );
            assert_eq!(v.arrangement_label(arrangement), name, "{arrangement}");
            assert!(v.arrangement(product, Some(arrangement)).is_some());
        }
        let count: usize = v.products.iter().map(|p| p.arrangements.len()).sum();
        assert_eq!(count, LABELS.len());
        assert_eq!(v.product_label("origin3000", None), "Origin 3000");
        assert_eq!(v.product_label("vax", None), "vax");
        assert_eq!(v.arrangement_label("vax"), "vax");
    }

    #[test]
    fn every_fixture_machine_is_covered() {
        let v = get();
        let fixture = fixture();
        for offering in items(&fixture["offerings"]) {
            let topology = text(&offering["topology"]);
            let product = text(&offering["product"]);
            assert!(
                v.arrangement(product, Some(topology)).is_some(),
                "{topology}"
            );
            let processor = &offering["processor"];
            let id = v.processor_id(text(&processor["id"]), topology);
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
        for topology in items(&fixture["topologies"]) {
            for slot in items(&topology["graphics"]["slots"]) {
                for family in items(&slot["families"]) {
                    for product in items(&family["products"]) {
                        assert_eq!(
                            v.graphics_name(text(&family["family"]), text(&product["product"])),
                            Some(text(&product["name"]))
                        );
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
            let arcs = ["o2", "o2plus", "indy", "indigo2"].contains(&id);
            let want = if arcs {
                ("fx.ARCS", "2")
            } else {
                ("fx.64", "1")
            };
            assert_eq!(v.installer_for(id), want, "{id}");
            assert_eq!(v.usb_input_only(id), id == "origin3000", "{id}");
            let memory = (id == "origin200").then_some(256);
            assert_eq!(v.default_memory_mib(id), memory, "{id}");
            let releases = ["indy", "indigo2"].contains(&id);
            assert_eq!(v.irix_releases(id).is_some(), releases, "{id}");
        }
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

    type Starting = (
        &'static str,
        &'static str,
        &'static [u32],
        &'static str,
        Option<(&'static str, Option<&'static str>)>,
    );

    /// Name, arrangement, CPUs per node, processor, graphics board and slot.
    #[rustfmt::skip]
    const STARTING: &[Starting] = &[
        ("indy", "indy", &[1], "r4400-150mhz", None),
        ("indigo2", "indigo2", &[1], "r4400-150mhz", None),
        ("octane2-iris", "octane2", &[1], "r10000-195mhz-1mb", None),
        ("origin200-1", "origin200", &[1], "r10000-180mhz-1mb", None),
        ("origin200-2", "origin200", &[2], "r10000-180mhz-1mb", None),
        ("origin200-rad4", "origin200", &[2], "r10000-180mhz-1mb", Some(("rad4", None))),
        ("origin200-dual", "origin200-dual", &[2, 2], "r10000-180mhz-1mb", None),
        ("origin200-impact", "origin200-gigachannel", &[1], "r10000-180mhz-1mb", Some(("si", None))),
        ("origin2000-impact", "origin2000-deskside", &[2], "r10000-180mhz-1mb", Some(("si", Some("io3")))),
        ("origin2000-8", "origin2000-rack", &[2, 2, 2, 2], "r10000-180mhz-1mb", None),
        ("onyx2-infinite-reality", "onyx2-deskside", &[2, 2], "r10000-180mhz-1mb", None),
        ("onyx2-rack-infinite-reality", "onyx2-rack", &[1], "r10000-180mhz-1mb", None),
        ("origin300-2", "origin300", &[2], "r14000-500mhz-2mb", None),
        ("origin3200", "origin3200", &[4, 4], "r12000-400mhz-8mb", None),
        ("origin3400", "origin3400", &[4, 4, 4, 4], "r12000-400mhz-8mb", None),
        ("origin3900", "origin3900-ip53", &[4, 4, 4, 4], "r16000-700mhz-8mb", None),
        ("onyx350", "onyx350-ip53", &[4], "r16000-800mhz-8mb", Some(("v12", None))),
        ("onyx3000-vpro", "onyx3000", &[4, 4], "r12000-400mhz-8mb", None),
        ("onyx3400-infinite-reality", "onyx3400-ir", &[4, 4, 4, 4], "r12000-400mhz-8mb", None),
        ("octane-impact", "octane", &[1], "r10000-195mhz-1mb", Some(("si", None))),
        ("octane2-impact", "octane2", &[1], "r12000-360mhz-2mb", Some(("si", None))),
        ("octane2-vpro", "octane2", &[1], "r12000-360mhz-2mb", None),
        ("fuel-1", "fuel", &[1], "r14000-500mhz-2mb", None),
        ("o2", "o2", &[1], "r10000-195mhz-1mb", None),
        ("tezro", "tezro-ip53", &[4], "r16000-700mhz-4mb", Some(("v12", Some("widget-12")))),
    ];

    #[test]
    fn starters_are_todays_presets() {
        let v = get();
        assert_eq!(v.starters.len(), STARTING.len());
        for (s, want) in v.starters.iter().zip(STARTING) {
            let graphics = s
                .graphics
                .first()
                .map(|g| (g.board.as_str(), g.slot.as_deref()));
            assert_eq!(
                (
                    s.id.as_str(),
                    s.arrangement.as_str(),
                    &s.processors[..],
                    s.processor.as_str(),
                    graphics
                ),
                *want
            );
        }
        let o2: Vec<_> = v.qemu.inputs("o2").collect();
        assert_eq!(
            o2,
            [
                ("password-clear-input", "1"),
                ("rom-at29c040a-protection", "disabled"),
                ("rom-at29c040a-lower-lock", "unlocked"),
                ("rom-at29c040a-upper-lock", "unlocked"),
            ]
        );
    }

    fn octane() -> Configuration<'static> {
        Configuration {
            product: "octane",
            arrangement: None,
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
            product: "origin3000",
            arrangement: Some("origin3200"),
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
                product: "origin2000",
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
                arrangement: Some("unlisted"),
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

    /// The names in `qemu` that no QEMU this Origami drives has: the version 3
    /// list has some, schema 4 others.
    fn stale(v: &Vocabulary, qemu: &Exceptions) -> Vec<String> {
        let (old, new) = (fixture(), schema_4());
        let offerings = items(&old["offerings"]);
        let topologies: Vec<_> = items(&new["machines"])
            .iter()
            .flat_map(|m| items(&m["topologies"]))
            .collect();
        let named =
            |list: &Value, key: &str, name: &str| items(list).iter().any(|i| i[key] == *name);
        let mut stale = vec![];
        for p in &qemu.processors {
            for arrangement in p.arrangements.iter().map(String::as_str) {
                let known = offerings
                    .iter()
                    .any(|o| o["topology"] == *arrangement && o["processor"]["id"] == p.name[..])
                    || topologies.iter().any(|t| {
                        t["name"] == *arrangement && named(&t["processors"], "id", &p.name)
                    });
                if !known {
                    stale.push(format!("{} on {arrangement}", p.name));
                }
            }
        }
        for input in &qemu.inputs {
            let arrangement = &v.starter(&input.starter).unwrap().arrangement[..];
            let known = topologies
                .iter()
                .any(|t| t["name"] == *arrangement && named(&t["properties"], "name", &input.name));
            if !known {
                stale.push(input.name.clone());
            }
        }
        for board in &qemu.boards {
            let known = topologies
                .iter()
                .flat_map(|t| items(&t["board-slots"]))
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
        assert_eq!(stale(v, &v.qemu), Vec::<String>::new());
        let planted: Exceptions = toml::from_str(
            r#"
            [[processor]]
            id = "r10000-195mhz-1mb"
            name = "cpu0"
            arrangements = ["fuel"]
            [[board]]
            id = "pci-scsi-53c810"
            name = "gone"
            [[input]]
            starter = "o2"
            name = "gone-input"
            value = "1"
            "#,
        )
        .unwrap();
        assert_eq!(stale(v, &planted), ["cpu0 on fuel", "gone-input", "gone"]);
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
                        if matches!(key, "settings" | "setting-definitions") {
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
        walk(&schema_4(), "", &mut names);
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
