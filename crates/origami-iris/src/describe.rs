//! The machines iris runs, in the product's neutral form.
//!
//! iris lists no machines in a form we can read, so this is authored here from
//! its source: `MachineProfile` and `GraphicsBoard` in its `config.rs`, and
//! the `CPUS` of each machine. Names are the vocabulary's and QEMU's; iris's
//! own are in `resources/vocabulary/engines/iris.toml`.

use crate::ENGINE;
use origami_engine::Result;
use origami_machine::graphics::Pipe;
use origami_machine::{vocabulary, Build, Description};
use serde_json::{json, Value};

/// Which iris runs the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Iris {
    /// The commit this build links, which can do less.
    Linked,
    /// A program the user names, taken to be iris's current main branch.
    External,
}

/// One arrangement iris builds.
pub(crate) struct Model {
    product: &'static str,
    arrangement: &'static str,
    /// The first is the default.
    processors: &'static [Processor],
    /// The most processors the linked iris fits on a node.
    linked_per_node: u32,
    banks: Banks,
    default_mib: u32,
    graphics: Graphics,
    pub scsi: Scsi,
    pub console: Console,
    /// The other serial lines, by channel from `a`, less the console's own.
    lines: &'static [(&'static str, &'static str)],
    network: (&'static str, &'static str),
    stores: &'static [(&'static str, u64, &'static str)],
    /// Whether QEMU keeps the clock chip's record in the same bytes.
    #[cfg(any(test, feature = "runner"))]
    pub shares_clock: bool,
    /// Whether iris keeps the machine's state as no other engine does.
    own_state: bool,
    /// The iris table with the keys of this machine alone.
    pub section: Option<&'static str>,
}

struct Processor {
    id: &'static str,
    /// iris's `[machine] cpu`.
    word: &'static str,
    populations: &'static [&'static [u32]],
    /// A bank size the PROM turns off with this processor.
    refused_bank: Option<u32>,
}

/// The memory banks of a node, filled from the first without a gap.
#[derive(Clone, Copy)]
struct Banks {
    /// In MiB, ascending.
    sizes: &'static [u32],
    count: usize,
    /// Whether banks go in equal pairs.
    paired: bool,
    /// Banks up to this size are used wherever they are enough.
    usual: u32,
}

enum Graphics {
    None,
    /// Part of the board, with nothing to choose.
    BuiltIn,
    Slot {
        name: &'static str,
        /// Family and product.
        default: Option<(&'static str, &'static str)>,
        boards: &'static [(&'static str, &'static str)],
        /// Boards only the current iris has.
        external_boards: &'static [(&'static str, &'static str)],
        /// Whether iris runs the machine without a board.
        bare: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scsi {
    /// Buses by QEMU's names, each with the highest target.
    Parallel(&'static [(&'static str, u32)]),
    /// Disks on the I-brick's loop.
    Fibre,
}

/// Where the PROM's console is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Console {
    A,
    B,
    /// The system controller's line, which iris serves on TCP only.
    L1,
}

const fn cpu(
    id: &'static str,
    word: &'static str,
    populations: &'static [&'static [u32]],
) -> Processor {
    Processor {
        id,
        word,
        populations,
        refused_bank: None,
    }
}

const ONE: &[&[u32]] = &[&[1]];
const ONE_OR_TWO: &[&[u32]] = &[&[1], &[2]];
const TWO_NODES: &[&[u32]] = &[&[1], &[2], &[1, 1], &[2, 2]];
const TWO_OR_FOUR: &[&[u32]] = &[&[4], &[2]];
const BRICKS: &[&[u32]] = &[&[4, 4], &[2, 2], &[1, 1], &[4], &[2], &[1]];
/// The V-brick of a V12 needs a C-brick of its own.
const BRICK_PAIRS: &[&[u32]] = &[&[4, 4], &[2, 2], &[1, 1]];

const GIO_CPUS: &[Processor] = &[
    cpu("r4400-150mhz", "r4400", ONE),
    cpu("r5000-180mhz-0mb", "r5000_180", ONE),
];
const OCTANE_CPUS: &[Processor] = &[
    cpu("r10000-195mhz-1mb", "r10000_195", ONE_OR_TWO),
    cpu("r12000-360mhz-2mb", "r12000_360", ONE_OR_TWO),
    cpu("r14000-600mhz-2mb", "r14000_600", ONE_OR_TWO),
];
/// The Origin PROM turns off 256 MiB banks at 180 MHz.
const fn origin_cpus(populations: &'static [&'static [u32]]) -> [Processor; 2] {
    [
        Processor {
            refused_bank: Some(256),
            ..cpu("r10000-180mhz-1mb", "r10000_180", populations)
        },
        cpu("r12000-270mhz-4mb", "r12000_270", populations),
    ]
}
const ORIGIN200_CPUS: &[Processor] = &origin_cpus(ONE_OR_TWO);
const ORIGIN2000_CPUS: &[Processor] = &origin_cpus(TWO_NODES);

/// iris has four banks; the app has always filled two.
const GIO_BANKS: Banks = Banks {
    sizes: &[8, 16, 32, 64, 128],
    count: 2,
    paired: false,
    usual: u32::MAX,
};
const OCTANE_BANKS: Banks = Banks {
    sizes: &[64, 128, 256, 512, 1024, 2048],
    count: 4,
    paired: false,
    usual: 512,
};
const ORIGIN_BANKS: Banks = Banks {
    sizes: &[64, 128, 256, 512],
    ..OCTANE_BANKS
};
const BRICK_BANKS: Banks = Banks {
    sizes: &[256, 512],
    count: 8,
    paired: true,
    usual: u32::MAX,
};
const TEZRO_BANKS: Banks = Banks {
    sizes: &[512, 1024],
    count: 8,
    paired: true,
    usual: u32::MAX,
};

const IMPACT: [(&str, &str); 3] = [
    ("mgras", "si"),
    ("mgras", "high-impact"),
    ("mgras", "max-impact"),
];
const INDY_BOARDS: &[(&str, &str)] = &[
    ("newport", "xl24"),
    ("gr2", "xz"),
    IMPACT[0],
    IMPACT[1],
    IMPACT[2],
];
const INDIGO2_BOARDS: &[(&str, &str)] = &[
    ("newport", "xl24"),
    ("gr2", "xz"),
    ("gr2", "extreme"),
    IMPACT[0],
    IMPACT[1],
    IMPACT[2],
];
const OCTANE_BOARDS: &[(&str, &str)] = &[
    ("mgras", "si"),
    ("mgras", "si-t"),
    ("mgras", "mxi"),
    ("odyssey", "v6"),
    ("odyssey", "v8"),
];
/// iris gives an Octane the Octane2's crossbar with a V10 or V12.
const OCTANE2_BOARDS: &[(&str, &str)] = &[
    ("mgras", "si"),
    ("mgras", "si-t"),
    ("mgras", "mxi"),
    ("odyssey", "v6"),
    ("odyssey", "v8"),
    ("odyssey", "v10"),
    ("odyssey", "v12"),
];
const V12: (&str, &str) = ("odyssey", "v12");

const NVRAM_32K: (&str, u64, &str) = ("nvram0", 32768, "zero");
const ORIGIN_STORES: &[(&str, u64, &str)] =
    &[NVRAM_32K, ("module0-nvram", 2048, "controller-nvram")];
const OCTANE_STORES: &[(&str, u64, &str)] = &[("nvram0", crate::nvram::OCTANE_SIZE, "zero")];

const WIDE: u32 = 15;
const NARROW: u32 = 7;
const IOC3_NETWORK: (&str, &str) = ("ioc3-ethernet", "ef0");
const GIO_NETWORK: (&str, &str) = ("seeq8003-ethernet", "ec0");
const GIO_LINES: &[(&str, &str)] = &[("tty2", "second-port"), ("tty1", "console")];
const IOC3_LINES: &[(&str, &str)] = &[("ioc3_a", "console"), ("ioc3_b", "second-port")];
const ORIGIN_LINES: &[(&str, &str)] = &[("ioc3_a", "console"), ("ioc3_b", "tablet")];
const FUEL_LINES: &[(&str, &str)] = &[("ioc3_a", "second-port"), ("ioc3_b", "tablet")];
const TEZRO_LINES: &[(&str, &str)] = &[
    ("ioc4_serial_0", "second-port"),
    ("ioc4_serial_1", "second-port"),
];

const INDY: Model = Model {
    product: "indy",
    arrangement: "indy",
    processors: GIO_CPUS,
    linked_per_node: 1,
    banks: GIO_BANKS,
    default_mib: 128,
    graphics: Graphics::Slot {
        name: "gio-graphics",
        default: Some(("newport", "xl24")),
        boards: INDY_BOARDS,
        external_boards: &[],
        bare: false,
    },
    scsi: Scsi::Parallel(&[("scsi.0", NARROW)]),
    console: Console::B,
    lines: GIO_LINES,
    network: GIO_NETWORK,
    stores: &[("nvram", crate::nvram::SIZE, "indy-nvram")],
    #[cfg(any(test, feature = "runner"))]
    shares_clock: false,
    own_state: false,
    section: None,
};

const INDIGO2: Model = Model {
    product: "indigo2",
    arrangement: "indigo2",
    graphics: Graphics::Slot {
        name: "gio-graphics",
        default: Some(("newport", "xl24")),
        boards: INDIGO2_BOARDS,
        external_boards: &[("gr2", "elan")],
        bare: false,
    },
    scsi: Scsi::Parallel(&[("scsi.0", NARROW), ("scsi.1", NARROW)]),
    stores: &[("nveeprom", crate::nvram::EEPROM_SIZE, "indigo2-eeprom")],
    ..INDY
};

const OCTANE: Model = Model {
    product: "octane",
    arrangement: "octane",
    processors: OCTANE_CPUS,
    linked_per_node: 2,
    banks: OCTANE_BANKS,
    default_mib: 256,
    graphics: Graphics::Slot {
        name: "widget-11",
        default: Some(("mgras", "si")),
        boards: OCTANE_BOARDS,
        external_boards: &[],
        bare: true,
    },
    scsi: Scsi::Parallel(&[("scsi.0", WIDE), ("scsi.1", WIDE)]),
    console: Console::A,
    lines: IOC3_LINES,
    network: IOC3_NETWORK,
    stores: OCTANE_STORES,
    #[cfg(any(test, feature = "runner"))]
    shares_clock: true,
    own_state: false,
    section: None,
};

const ORIGIN200: Model = Model {
    product: "origin200",
    arrangement: "origin200",
    processors: ORIGIN200_CPUS,
    linked_per_node: 1,
    banks: ORIGIN_BANKS,
    graphics: Graphics::None,
    lines: ORIGIN_LINES,
    stores: ORIGIN_STORES,
    section: Some("origin200"),
    ..OCTANE
};

const ORIGIN2000: Model = Model {
    product: "origin2000",
    arrangement: "origin2000-deskside",
    processors: ORIGIN2000_CPUS,
    section: Some("origin2000"),
    ..ORIGIN200
};

const TEZRO: Model = Model {
    product: "tezro",
    arrangement: "tezro-ip53",
    processors: &[
        cpu("r16000-700mhz-4mb", "r16000_700", TWO_OR_FOUR),
        cpu("r16000-800mhz-4mb-rev22", "r16000_800", &[&[4]]),
        cpu("r16000-900mhz-8mb", "r16000_900", &[&[4]]),
    ],
    linked_per_node: 4,
    banks: TEZRO_BANKS,
    default_mib: 4096,
    graphics: Graphics::Slot {
        name: "widget-12",
        default: None,
        boards: &[V12],
        external_boards: &[],
        bare: true,
    },
    console: Console::L1,
    lines: TEZRO_LINES,
    network: ("bcm5701-ethernet", "tg0"),
    stores: &[NVRAM_32K],
    section: Some("tezro"),
    ..OCTANE
};

const ORIGIN3200: Model = Model {
    product: "origin3000",
    arrangement: "origin3200",
    processors: &[cpu("r12000-400mhz-8mb", "r12000_400", BRICKS)],
    linked_per_node: 1,
    banks: BRICK_BANKS,
    default_mib: 1024,
    graphics: Graphics::None,
    scsi: Scsi::Fibre,
    lines: FUEL_LINES,
    network: IOC3_NETWORK,
    section: Some("origin3200"),
    ..TEZRO
};

pub(crate) const MODELS: &[Model] = &[
    INDY,
    INDIGO2,
    Model {
        arrangement: "indigo2_ip28",
        processors: &[cpu("r10000-195mhz-1mb", "r10000_195", ONE)],
        banks: Banks {
            sizes: &[8, 16, 32, 64, 128, 256, 512],
            count: 4,
            paired: false,
            usual: u32::MAX,
        },
        default_mib: 256,
        graphics: Graphics::Slot {
            name: "gio-graphics",
            default: Some(("mgras", "si")),
            boards: INDY_BOARDS,
            external_boards: &[],
            bare: false,
        },
        scsi: Scsi::Parallel(&[("scsi.0", NARROW)]),
        stores: &[("nveeprom", crate::nvram::EEPROM_SIZE, "erased")],
        ..INDIGO2
    },
    Model {
        product: "o2",
        arrangement: "o2",
        processors: &[
            cpu("r5000-180mhz-0mb", "r5000_180", ONE),
            cpu("r10000-250mhz-1mb", "r10000_250", ONE),
            cpu("r12000-400mhz-2mb", "r12000_400", ONE),
        ],
        linked_per_node: 1,
        banks: Banks {
            sizes: &[32, 64, 128, 256],
            count: 4,
            paired: false,
            usual: u32::MAX,
        },
        graphics: Graphics::BuiltIn,
        scsi: Scsi::Parallel(&[("aic0.0", NARROW), ("aic1.0", NARROW)]),
        lines: &[("mace_a", "console"), ("mace_b", "second-port")],
        network: ("mace-ethernet", "ec0"),
        // The clock chip's RAM goes in a file of iris's own beside the flash.
        stores: &[("node0-flash", 512 << 10, "boot-prom")],
        #[cfg(any(test, feature = "runner"))]
        shares_clock: false,
        own_state: true,
        ..OCTANE
    },
    OCTANE,
    Model {
        product: "octane2",
        arrangement: "octane2",
        graphics: Graphics::Slot {
            name: "widget-11",
            default: Some(V12),
            boards: OCTANE2_BOARDS,
            external_boards: &[],
            bare: true,
        },
        ..OCTANE
    },
    ORIGIN200,
    ORIGIN2000,
    Model {
        arrangement: "origin2000-rack",
        ..ORIGIN2000
    },
    Model {
        product: "onyx2",
        arrangement: "onyx2-deskside",
        graphics: Graphics::Slot {
            name: "io4",
            default: Some(("kona", "ir2")),
            boards: &[("kona", "ir2"), ("kona", "ir2e")],
            external_boards: &[("kona", "ir3")],
            bare: true,
        },
        section: Some("onyx2"),
        ..ORIGIN2000
    },
    Model {
        product: "fuel",
        arrangement: "fuel",
        processors: &[cpu("r14000-500mhz-2mb", "r14000_500", ONE)],
        linked_per_node: 1,
        banks: Banks {
            sizes: &[256],
            count: 2,
            paired: true,
            usual: u32::MAX,
        },
        default_mib: 512,
        graphics: Graphics::Slot {
            name: "widget-13",
            default: Some(V12),
            boards: &[("odyssey", "v10"), V12],
            external_boards: &[],
            bare: true,
        },
        lines: FUEL_LINES,
        network: IOC3_NETWORK,
        section: Some("fuel"),
        ..TEZRO
    },
    TEZRO,
    Model {
        arrangement: "tezro-one-processor",
        processors: &[cpu("r16000-700mhz-4mb", "r16000_700", ONE)],
        ..TEZRO
    },
    Model {
        arrangement: "tezro-ip59",
        processors: &[cpu("r16000-1000mhz-16mb", "r16000_1000", TWO_OR_FOUR)],
        ..TEZRO
    },
    ORIGIN3200,
    Model {
        arrangement: "onyx3000",
        processors: &[cpu("r12000-400mhz-8mb", "r12000_400", BRICK_PAIRS)],
        graphics: Graphics::Slot {
            name: "vbrick-v12",
            default: Some(V12),
            boards: &[V12],
            external_boards: &[],
            bare: false,
        },
        section: Some("onyx3000"),
        ..ORIGIN3200
    },
];

impl Banks {
    /// The banks that make `mib`, the largest first; None if they cannot.
    fn fill(&self, mib: u32, refused: Option<u32>) -> Option<Vec<u32>> {
        let sizes = |max: u32| {
            let takes = move |size: &&u32| **size <= max && Some(**size) != refused;
            self.sizes.iter().rev().filter(takes).copied()
        };
        let step = if self.paired { 2 } else { 1 };
        let fill = |max: u32| {
            let mut left = mib;
            let mut filled = vec![];
            while left > 0 && filled.len() < self.count {
                let size = sizes(max).find(|size| size * step <= left)?;
                filled.extend(std::iter::repeat_n(size, step as usize));
                left -= size * step;
            }
            (left == 0 && !filled.is_empty()).then_some(filled)
        };
        fill(self.usual).or_else(|| fill(u32::MAX))
    }

    /// Every total they make.
    fn totals(&self, refused: Option<u32>) -> Vec<u32> {
        let least = self.sizes[0];
        let most = self.sizes[self.sizes.len() - 1] * self.count as u32;
        (1..=most / least)
            .map(|n| n * least)
            .filter(|&mib| self.fill(mib, refused).is_some())
            .collect()
    }
}

/// The model `build` is, and its processor.
fn parts(build: &Build) -> Result<(&'static Model, &'static Processor)> {
    let model = MODELS.iter().find(|m| m.arrangement == build.topology);
    model
        .and_then(|m| Some((m, m.processors.iter().find(|p| p.id == build.processor.id)?)))
        .ok_or_else(|| format!("iris does not build {}", build.id).into())
}

impl Model {
    pub fn of(build: &Build) -> Result<&'static Self> {
        Ok(parts(build)?.0)
    }

    /// iris's `[machine] profile`.
    pub fn profile(&self) -> &'static str {
        names().profile(self.arrangement)
    }

    /// The name of the line on serial channel `a` or `b`.
    pub fn line(&self, channel: Console) -> &'static str {
        match channel {
            Console::A => self.lines[0].0,
            Console::B => self.lines[1].0,
            Console::L1 => "l1",
        }
    }

    /// iris's `[graphics] board` for a machine with `pipes`; None for iris's
    /// own choice, or where there is none to make.
    pub fn board(&self, pipes: &[Pipe]) -> Option<String> {
        let Some(pipe) = pipes.first() else {
            let built_in = matches!(self.graphics, Graphics::BuiltIn);
            return (!built_in).then(|| "none".into());
        };
        if pipe.family == "newport" {
            return None;
        }
        let name = names().graphics_name(&pipe.family, &pipe.product);
        let two = pipe.settings.get("rm-count").is_some_and(|n| n == "2");
        Some(format!("{name}{}", if two { ":2rm" } else { "" }))
    }

    /// Whether iris runs the machine without the graphics board it has.
    pub fn runs_bare(&self) -> bool {
        matches!(self.graphics, Graphics::Slot { bare: true, .. })
    }

    fn describe(&self, iris: Iris) -> Value {
        let linked = iris == Iris::Linked;
        let built = |population: &&&[u32]| {
            !linked || population.iter().all(|&cpus| cpus <= self.linked_per_node)
        };
        let processors = self.processors.iter().enumerate().map(|(index, p)| {
            let part = vocabulary::get().processor(p.id);
            let part = part.unwrap_or_else(|| panic!("the vocabulary has no {}", p.id));
            json!({
                "id": p.id,
                "default": index == 0,
                "cpu-type": part.family,
                "clock-hz": u64::from(part.mhz) * 1_000_000,
                "cache-mib": part.cache_kib.unwrap_or(0) / 1024,
                "populations": p.populations.iter().filter(built).collect::<Vec<_>>(),
                "memory": {
                    "accepted-mib": self.memory(p),
                    "default-mib": self.default_mib,
                },
            })
        });
        let line = |name: &str, kind: &str, serial: usize| json!({"kind": kind, "node": 0, "chardev": name, "serial": serial});
        let mut lines: Vec<_> = self
            .lines
            .iter()
            .map(|&(name, kind)| (name, kind))
            .collect();
        if self.console == Console::L1 {
            lines.insert(0, ("l1", "console"));
        }
        lines.sort_by_key(|(_, kind)| *kind != "console");
        let lines = lines.iter().enumerate();
        let buses: Vec<_> = match self.scsi {
            Scsi::Parallel(buses) => buses
                .iter()
                .map(|&(bus, last)| json!({"bus": bus, "targets": (1..=last).collect::<Vec<_>>()}))
                .collect(),
            Scsi::Fibre => {
                let targets: Vec<_> = (0..=125).collect();
                vec![json!({"bus": "scsi.0", "type": "fc-loop", "targets": targets})]
            }
        };
        let stores = self.stores.iter();
        let (network, interface) = self.network;
        json!({
            "name": self.arrangement,
            "plain-id": true,
            "own-state": self.own_state,
            "populations": self.processors[0].populations.iter().filter(built).collect::<Vec<_>>(),
            "processors": processors.collect::<Vec<_>>(),
            "graphics": self.slot(linked),
            "stores": stores
                .map(|(name, size, initial)| json!({"name": name, "size": size, "initial": initial}))
                .collect::<Vec<_>>(),
            "hostid-source": "address",
            "scsi-buses": buses,
            "serial-lines": lines.map(|(i, (name, kind))| line(name, kind, i)).collect::<Vec<_>>(),
            "networks": [{"kind": network, "interface": interface, "default": true, "mac": {"derived": true}}],
            "engine": {ENGINE: {"display": self.shows_a_picture()}},
        })
    }

    fn memory(&self, processor: &Processor) -> Vec<u32> {
        // The app has always offered an Indy and an Indigo2 these.
        if std::ptr::eq(self.processors, GIO_CPUS) {
            return vec![32, 64, 128, 256];
        }
        self.banks.totals(processor.refused_bank)
    }

    /// Whether the machine has a picture as it comes.
    fn shows_a_picture(&self) -> bool {
        match &self.graphics {
            Graphics::None => false,
            Graphics::BuiltIn => true,
            Graphics::Slot { default, .. } => default.is_some(),
        }
    }

    fn slot(&self, linked: bool) -> Value {
        let Graphics::Slot {
            name,
            default,
            boards,
            external_boards,
            bare,
        } = &self.graphics
        else {
            return Value::Null;
        };
        let external = external_boards.iter().filter(|_| !linked);
        let mut families: Vec<(&str, Vec<Value>)> = vec![];
        for &(family, product) in boards.iter().chain(external) {
            let product = json!({
                "product": product,
                "description": "",
                "fidelity": "implemented",
                "settings": settings(product),
            });
            match families.iter_mut().find(|(known, _)| *known == family) {
                Some((_, products)) => products.push(product),
                None => families.push((family, vec![product])),
            }
        }
        let default = default.map(|(family, product)| {
            let settings = settings(product).into_iter();
            let settings = settings.map(|s| json!({"name": s["name"], "value": s["default"]}));
            json!({
                "family": family,
                "product": product,
                "settings": settings.collect::<Vec<_>>(),
            })
        });
        json!({
            "max-pipes": 1,
            "headless": bare,
            "headless-refused": "iris has no such machine without a board",
            "slots": [{
                "name": name,
                "description": "the graphics slot",
                "placement": [],
                "default": default,
                "changeable": false,
                "families": families
                    .into_iter()
                    .map(|(family, products)| {
                        json!({"family": family, "device": family, "products": products})
                    })
                    .collect::<Vec<_>>(),
            }],
        })
    }
}

/// The choices of an InfiniteReality pipe, by QEMU's names. iris presents a
/// DG5-8 display board with every one.
fn settings(product: &str) -> Vec<Value> {
    let (geometry, manager, managers, texture): (_, _, &[&str], _) = match product {
        "ir2" => ("ge14-4", "rm7", &["1", "2"], "64"),
        "ir2e" => ("ge16-4", "rm9", &["1", "2"], "64"),
        "ir3" => ("ge16-4", "rm9", &["1"], "256"),
        _ => return vec![],
    };
    let setting = |name: &str, description: &str, values: &[&str]| {
        let offered = values.iter().map(|v| json!({"value": v, "description": v}));
        json!({
            "name": name,
            "description": description,
            "values": offered.collect::<Vec<_>>(),
            "default": values[values.len() - 1],
            "changeable": false,
        })
    };
    vec![
        setting("geometry", "geometry board", &[geometry]),
        setting("rm-type", "raster-manager board", &[manager]),
        setting("rm-count", "raster-manager boards in the pipe", managers),
        setting(
            "texture-mb",
            "texture memory on each raster manager, in MB",
            &[texture],
        ),
        setting("display", "display generator board", &["dg5-8"]),
    ]
}

/// The names iris has for the vocabulary's parts.
fn names() -> &'static vocabulary::Exceptions {
    &vocabulary::get().iris
}

/// The banks of each node of `build`, which has `mib` a node.
pub(crate) fn banks_for(build: &Build, mib: u32) -> Result<Vec<u32>> {
    let (model, processor) = parts(build)?;
    model
        .banks
        .fill(mib, processor.refused_bank)
        .ok_or_else(|| {
            let sizes = model.banks.sizes;
            format!("{mib} MiB cannot be made from iris's {sizes:?} MiB banks").into()
        })
}

/// iris's `[machine] cpu`.
pub(crate) fn cpu_word(build: &Build) -> Result<&'static str> {
    Ok(parts(build)?.1.word)
}

/// What `iris` can build.
pub fn description(iris: Iris) -> Description {
    let machines = MODELS.iter().map(|model| {
        let first = MODELS.iter().find(|m| m.product == model.product);
        json!({
            "name": model.product,
            "default-topology": first.map(|m| m.arrangement),
            "topologies": [model.describe(iris)],
        })
    });
    Description::read(
        ENGINE,
        json!({
            "schema": {"major": 4, "minor": 0},
            "machines": machines.collect::<Vec<_>>(),
        }),
    )
    .expect("the iris description is well formed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn build(iris: Iris, id: &str) -> Option<Build> {
        description(iris).configuration(&id.parse().unwrap())
    }

    #[test]
    fn banks_fill_largest_first_and_refuse_what_they_cannot_make() {
        let fill = |id: &str, mib| banks_for(&build(Iris::External, id).unwrap(), mib).ok();
        assert_eq!(fill("indy.1", 256), Some(vec![128, 128]));
        assert_eq!(fill("indy.1", 192), Some(vec![128, 64]));
        assert_eq!(fill("indy.1", 32), Some(vec![32]));
        assert_eq!(fill("indy.1", 384), None);
        assert_eq!(fill("indy.1", 4), None);
        // 2 GiB banks only where smaller ones are not enough.
        assert_eq!(fill("octane2.1", 1024), Some(vec![512, 512]));
        assert_eq!(fill("octane2.1", 4096), Some(vec![2048, 2048]));
        // The PROM turns off a 256 MiB bank at 180 MHz.
        assert_eq!(fill("origin200.1", 256), Some(vec![128, 128]));
        let fast = "origin200.1.r12000-270mhz-4mb";
        assert_eq!(fill(fast, 256), Some(vec![256]));
        // Equal pairs, and exactly two banks in a Fuel.
        assert_eq!(fill("fuel.1", 512), Some(vec![256, 256]));
        assert_eq!(fill("fuel.1", 256), None);
        assert_eq!(fill("tezro-ip53.4", 4096), Some(vec![1024; 4]));
        assert_eq!(fill("origin3200.4-4", 1536), Some(vec![512, 512, 256, 256]));
    }

    #[test]
    fn every_machine_takes_the_memory_it_offers_and_its_default() {
        for iris in [Iris::Linked, Iris::External] {
            for build in description(iris).configurations() {
                let memory = &build.memory;
                assert!(memory.accepted.contains(&memory.default), "{}", build.id);
                for &mib in &memory.accepted {
                    let banks = banks_for(&build, mib).unwrap();
                    assert_eq!(banks.iter().sum::<u32>(), mib, "{}", build.id);
                }
            }
        }
    }

    #[test]
    fn the_linked_iris_builds_part_of_what_the_current_one_does() {
        let ids = |iris| -> BTreeSet<String> {
            let machines = description(iris).configurations();
            machines.iter().map(|build| build.id.to_string()).collect()
        };
        let (linked, external) = (ids(Iris::Linked), ids(Iris::External));
        assert!(linked.is_subset(&external));
        for (id, in_linked) in [
            ("octane2.2", true),
            ("tezro-ip53.4", true),
            ("origin2000-deskside.1-1", true),
            ("origin200.2", false),
            ("onyx2-deskside.2-2", false),
            ("origin3200.4-4", false),
            ("onyx3000.1-1", true),
        ] {
            assert!(external.contains(id), "{id}");
            assert_eq!(linked.contains(id), in_linked, "{id}");
        }
        let elan = |iris| {
            let machines = description(iris);
            let slot = &machines
                .topology("indigo2")
                .unwrap()
                .graphics
                .as_ref()
                .unwrap()
                .slots[0];
            slot.offer("elan").is_some()
        };
        assert!(elan(Iris::External) && !elan(Iris::Linked));
    }

    #[test]
    fn the_exceptions_name_only_what_iris_builds() {
        let machines = description(Iris::External);
        for machine in &names().machines {
            assert!(
                machines.topology(&machine.arrangement).is_some(),
                "{}",
                machine.arrangement
            );
        }
        for processor in &names().processors {
            for arrangement in &processor.arrangements {
                let topology = machines.topology(arrangement).unwrap();
                assert!(topology.processors.iter().any(|p| p.id == processor.id));
            }
        }
        let slots = machines
            .topologies
            .iter()
            .filter_map(|t| t.graphics.as_ref());
        let offered: BTreeSet<_> = slots
            .flat_map(|g| &g.slots[0].families)
            .flat_map(|f| {
                f.products
                    .iter()
                    .map(|p| (f.family.as_str(), p.product.as_str()))
            })
            .collect();
        for board in &names().graphics {
            assert!(offered.contains(&(board.family.as_str(), board.board.as_str())));
        }
        assert!(names().stand_ins.is_empty());
        for (family, product) in offered {
            assert!(vocabulary::get().graphics_name(family, product).is_some());
        }
    }

    /// A preset both engines could make would go to iris, whatever QEMU has.
    #[test]
    fn iris_takes_only_its_own_presets() {
        let presets = origami_machine::profiles::presets(&description(Iris::Linked));
        let names: Vec<_> = presets.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["indy", "indigo2", "octane2-iris"]);
    }

    /// Where both engines keep a chip's contents, the file is the same.
    #[test]
    fn stores_lines_and_slots_have_qemus_names() {
        let reply = include_str!("../../../tests/fixtures/describe-mips64.json");
        let qemu = Description::read("qemu", serde_json::from_str(reply).unwrap()).unwrap();
        let mut compared = 0;
        for ours in description(Iris::External).topologies {
            let Some(theirs) = qemu.topology(&ours.name) else {
                continue;
            };
            compared += 1;
            assert_eq!(ours.product(), theirs.product());
            for store in &ours.stores {
                let same = |s: &&origami_machine::describe::Store| s.name == store.name;
                let theirs = theirs.stores.iter().find(same).expect(&store.name);
                assert_eq!(theirs.size, store.size, "{} {}", ours.name, store.name);
            }
            for line in &ours.serial_lines {
                let same = |l: &&origami_machine::describe::SerialLine| l.chardev == line.chardev;
                let theirs = theirs.serial_lines.iter().find(same).expect(&ours.name);
                assert_eq!(theirs.kind, line.kind, "{} {:?}", ours.name, line.chardev);
            }
            for (ours, theirs) in ours.scsi_buses.iter().zip(&theirs.scsi_buses) {
                assert_eq!(
                    (&ours.bus, ours.kind == "fc-loop"),
                    (&theirs.bus, theirs.kind == "fc-loop")
                );
            }
            let clock = |s: &origami_machine::describe::Store| s.name.ends_with("-clock");
            let model = MODELS.iter().find(|m| m.arrangement == ours.name).unwrap();
            assert_eq!(ours.own_state, ours.name == "o2");
            assert_eq!(
                model.shares_clock,
                !ours.own_state && theirs.stores.iter().any(clock),
                "{}",
                ours.name
            );
            assert_eq!(ours.networks[0].kind, theirs.networks[0].kind);
            assert_eq!(ours.networks[0].interface, theirs.networks[0].interface);
            if let Some(graphics) = &ours.graphics {
                let slots = &theirs.graphics.as_ref().unwrap().slots;
                assert!(
                    slots.iter().any(|s| s.name == graphics.slots[0].name),
                    "{}",
                    ours.name
                );
            }
        }
        assert_eq!(compared, 13);
    }

    #[test]
    fn an_octane2_is_an_r10000_here_and_an_r12000_on_qemu() {
        let ours = build(Iris::Linked, "octane2.1").unwrap();
        assert_eq!(ours.processor.id, "r10000-195mhz-1mb");
        // One made before iris offered a choice stored this id.
        let stored = build(Iris::Linked, "octane2.1.r10000-195mhz").unwrap();
        assert_eq!(stored.processor, ours.processor);
        let as_qemu = build(Iris::Linked, "octane2.1.r12000-360mhz-2mb").unwrap();
        assert_eq!(cpu_word(&as_qemu).unwrap(), "r12000_360");
    }

    #[test]
    fn a_machine_that_recorded_no_board_keeps_the_one_it_had() {
        let machines = description(Iris::Linked);
        for (model, board) in [("indy", None), ("indigo2", None), ("octane2", Some("v12"))] {
            let old = format!(
                "format = 5\n[engine]\nid = \"iris\"\n[machine]\nmodel = \"{model}\"\n\
                 topology = \"{model}\"\nnodes = 1\ncpus_per_node = 1\n\
                 memory_per_node = \"128MiB\"\n"
            );
            let mut file = origami_machine::MachineFile::parse(&old).unwrap();
            assert_eq!(machines.check(&file), []);
            let build = machines.build(&file.machine).unwrap();
            let model = Model::of(&build).unwrap();
            assert_eq!(model.board(&file.pipe).as_deref(), board);
            // Without one, only a machine iris runs bare is built.
            file.pipe.clear();
            assert_eq!(machines.check(&file).is_empty(), model.runs_bare());
            assert_eq!(model.board(&file.pipe).as_deref(), Some("none"));
        }
    }

    #[test]
    fn the_indy_and_indigo2_install_nothing_after_6_5_22() {
        use origami_machine::install::releases_for;
        for build in description(Iris::Linked).configurations() {
            let names: Vec<_> = releases_for(&build).iter().map(|r| r.name).collect();
            match build.product.as_str() {
                "indy" | "indigo2" => assert_eq!(names, ["6.5.22", "6.2", "5.3"], "{}", build.id),
                "octane2" => assert_eq!(names, ["6.5.30", "6.5.22"]),
                _ => (),
            }
        }
    }

    #[test]
    fn a_plain_machine_has_a_plain_label_and_a_plain_id() {
        let label = |id: &str| {
            let build = build(Iris::Linked, id).unwrap();
            assert_eq!(build.id.to_string(), id);
            origami_machine::listing::build_label(&build)
        };
        assert_eq!(label("indy.1"), "Indy, 1 CPU");
        assert_eq!(label("indigo2.1"), "Indigo2, 1 CPU");
        assert_eq!(label("octane2.1"), "Octane2, 1 CPU");
        assert_eq!(
            label("indy.1.r5000-180mhz-0mb"),
            "Indy, 1 CPU, R5000 180 MHz"
        );
    }
}
