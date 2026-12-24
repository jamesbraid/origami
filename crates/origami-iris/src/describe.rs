//! The machines iris runs. It lists none in a form we can read, so they are
//! written here from `config.rs` and the `CPUS` of each machine in its source.

use crate::ENGINE;
use origami_engine::Result;
use origami_machine::describe::{Ask, Problem, Request};
use origami_machine::graphics::Pipe;
use origami_machine::modules::{Cable, Module};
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

/// One product iris builds.
pub(crate) struct Model {
    product: &'static str,
    made_of: MadeOf,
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
    pub shares_clock: bool,
    /// The iris table with the keys of this machine alone.
    pub section: Option<&'static str>,
}

/// What the machine is put together from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MadeOf {
    /// One box, with nothing to list.
    Whole,
    /// One module, of this type and at this location.
    Module(&'static str, &'static str),
    /// A C-brick for each node board and an I-brick, which the first is cabled
    /// to; the second has the V-brick of a V12.
    Bricks { v_brick: bool },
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
    made_of: MadeOf::Whole,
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
    shares_clock: false,
    section: None,
};

const INDIGO2: Model = Model {
    product: "indigo2",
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
    made_of: MadeOf::Whole,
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
    shares_clock: true,
    section: None,
};

const ORIGIN200: Model = Model {
    product: "origin200",
    made_of: MadeOf::Module("origin200-module", "0"),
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
    product: "origin2000-deskside",
    made_of: MadeOf::Module("origin2000", "1"),
    processors: ORIGIN2000_CPUS,
    section: Some("origin2000"),
    ..ORIGIN200
};

const TEZRO: Model = Model {
    product: "tezro",
    made_of: MadeOf::Module("tezro", "1"),
    processors: &[
        cpu("r16000-700mhz-4mb", "r16000_700", &[&[4], &[2], &[1]]),
        cpu("r16000-800mhz-4mb-rev22", "r16000_800", &[&[4]]),
        cpu("r16000-900mhz-8mb", "r16000_900", &[&[4]]),
        cpu("r16000-1000mhz-16mb", "r16000_1000", &[&[4], &[2]]),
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
    product: "origin3200",
    made_of: MadeOf::Bricks { v_brick: false },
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
        product: "indigo2-ip28",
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
        stores: &[
            ("node0-flash", 512 << 10, "boot-prom"),
            ("nvram0", crate::nvram::OCTANE_SIZE, "zero"),
        ],
        ..OCTANE
    },
    OCTANE,
    Model {
        product: "octane2",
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
        product: "origin2000-rack",
        ..ORIGIN2000
    },
    Model {
        product: "onyx2-deskside",
        made_of: MadeOf::Module("onyx2", "1"),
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
        made_of: MadeOf::Whole,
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
    ORIGIN3200,
    Model {
        product: "onyx3000",
        made_of: MadeOf::Bricks { v_brick: true },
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
    let model = MODELS.iter().find(|m| m.product == build.product);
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
        names().profile(self.product)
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

    /// The machine type, with the processors it takes.
    fn describe(&self, iris: Iris) -> Value {
        let processors = self.processors.iter().enumerate().map(|(index, p)| {
            let part = vocabulary::get().processor(p.id);
            let part = part.unwrap_or_else(|| panic!("the vocabulary has no {}", p.id));
            let mut counts: Vec<_> = self.populations(p, iris).map(|boards| boards[0]).collect();
            counts.sort_unstable_by(|a, b| b.cmp(a));
            counts.dedup();
            json!({
                "id": p.id,
                "default": index == 0,
                "cpu-type": part.family,
                "clock-hz": u64::from(part.mhz) * 1_000_000,
                "cache-mib": part.cache_kib.unwrap_or(0) / 1024,
                "cpus-per-node": counts,
                "memory": {
                    "accepted-mib": self.memory(p),
                    "default-mib": self.default_mib,
                },
            })
        });
        let sizes = self.populations(&self.processors[0], iris);
        let (modules, most) = match self.made_of {
            MadeOf::Whole => (vec![], None),
            MadeOf::Module(kind, _) => (vec![kind], Some(1)),
            MadeOf::Bricks { v_brick } => {
                let mut kinds = vec!["c-brick", "i-brick"];
                kinds.extend(v_brick.then_some("v-brick"));
                (kinds, Some(3 + u32::from(v_brick)))
            }
        };
        json!({
            "name": self.product,
            "sizes": sizes
                .map(|boards| json!({"smp": boards.iter().sum::<u32>(), "nodes": boards.len()}))
                .collect::<Vec<_>>(),
            "processors": processors.collect::<Vec<_>>(),
            "modules": modules,
            "max-modules": most,
            "hostid-source": "address",
        })
    }

    /// The sizes `iris` has the machine in with `processor`.
    fn populations(
        &self,
        processor: &Processor,
        iris: Iris,
    ) -> impl Iterator<Item = &'static &'static [u32]> {
        let most = match iris {
            Iris::Linked => self.linked_per_node,
            Iris::External => u32::MAX,
        };
        let sizes = processor.populations.iter();
        sizes.filter(move |boards| boards.iter().all(|&cpus| cpus <= most))
    }

    /// The modules and cables of the machine with `population` as it comes. The
    /// locations are QEMU's, as iris has none.
    fn standard(&self, population: &[u32]) -> (Vec<Module>, Vec<Cable>) {
        let module = |at: &str, kind: &str, nodes: &[u32]| Module {
            at: at.into(),
            kind: kind.into(),
            nodes: nodes.to_vec(),
            partition: None,
        };
        let v_brick = match self.made_of {
            MadeOf::Whole => return (vec![], vec![]),
            MadeOf::Module(kind, at) => return (vec![module(at, kind, population)], vec![]),
            MadeOf::Bricks { v_brick } => v_brick,
        };
        let cable = |a: &str, b: &str| Cable {
            ends: [a.into(), b.into()],
        };
        let c_bricks = ["001c04", "001c07"].into_iter().zip(population);
        let mut modules: Vec<_> = c_bricks
            .map(|(at, cpus)| module(at, "c-brick", &[*cpus]))
            .collect();
        let mut cables = vec![cable("001c04/xio", "001i14/a")];
        if population.len() > 1 {
            cables.insert(0, cable("001c04/link", "001c07/link"));
        }
        modules.push(module("001i14", "i-brick", &[]));
        if v_brick {
            modules.push(module("001x10", "v-brick", &[]));
            cables.push(cable("001c07/xio", "001x10/a"));
        }
        (modules, cables)
    }

    /// The machine with `population`, whole, of `modules` and `cables`.
    fn configuration(
        &self,
        iris: Iris,
        processor: &Processor,
        population: &[u32],
        (modules, cables): (Vec<Module>, Vec<Cable>),
    ) -> Value {
        // The I-brick has the machine's own I/O, and its console is on the
        // system controller of the C-brick it is cabled to.
        let of_kind = |kind: &str| modules.iter().find(|m| m.kind == kind).map(|m| &m.at);
        let (c_brick, i_brick) = match self.made_of {
            MadeOf::Bricks { .. } => (first_c_brick(&modules, &cables), of_kind("i-brick")),
            _ => (None, None),
        };
        let mut lines = self.lines.to_vec();
        if self.console == Console::L1 {
            lines.insert(0, ("l1", "console"));
        }
        lines.sort_by_key(|(_, kind)| *kind != "console");
        let lines = lines.iter().enumerate().map(|(serial, (name, kind))| {
            let at = if *name == "l1" { c_brick } else { i_brick };
            json!({"kind": kind, "node": 0, "chardev": name, "serial": serial, "at": at})
        });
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
        let stores = self.stores.iter().map(|(name, size, initial)| {
            json!({"name": name, "size": size, "initial": initial, "at": i_brick})
        });
        let (network, interface) = self.network;
        json!({
            "machine": self.product,
            "population": population,
            "processor": processor.id,
            "graphics": self.slot(iris == Iris::Linked, of_kind("v-brick")),
            "stores": stores.collect::<Vec<_>>(),
            "scsi-buses": buses,
            "serial-lines": lines.collect::<Vec<_>>(),
            "networks": [{"kind": network, "interface": interface, "default": true, "mac": {"derived": true}}],
            "engine": {ENGINE: {"display": self.shows_a_picture()}},
            "modules": modules,
            "cables": cables,
        })
    }

    /// The machine `request` lists the modules of. It has to be one of iris's
    /// own, which has its bricks wherever in the rack the request puts them.
    fn listed(&self, iris: Iris, request: &Request) -> std::result::Result<Value, Vec<Problem>> {
        let refuse =
            |code, part: &str, message: String| Err(vec![Problem::new(code, part, message)]);
        let modules = &request.modules;
        let kinds = match self.made_of {
            MadeOf::Bricks { v_brick: false } => "one or two C-bricks and an I-brick",
            MadeOf::Bricks { v_brick: true } => "two C-bricks, an I-brick and a V-brick",
            MadeOf::Module(..) => "one module",
            MadeOf::Whole => {
                let error = format!(
                    "iris's {} is one box, with no modules to list",
                    self.product
                );
                return refuse("module", &modules[0].at, error);
            }
        };
        let boards = modules.iter().flat_map(|module| &module.nodes);
        let population: Vec<_> = boards.copied().collect();
        let id = request
            .processor
            .as_deref()
            .unwrap_or(self.processors[0].id);
        let Some(processor) = self.processors.iter().find(|p| p.id == id) else {
            return refuse("processor", "processor", format!("iris has no {id} in it"));
        };
        let (usual, usual_cables) = self.standard(&population);
        let mut spare: Vec<_> = usual.iter().collect();
        for module in modules {
            let like = |m: &&Module| m.kind == module.kind && m.nodes.len() == module.nodes.len();
            match spare.iter().position(like) {
                Some(index) => drop(spare.remove(index)),
                None => {
                    let error = format!("iris makes this {} from {kinds} alone", self.product);
                    return refuse("module", &module.at, error);
                }
            }
        }
        let sizes = self.populations(processor, iris);
        if !spare.is_empty() || !sizes.into_iter().any(|size| *size == population) {
            let error = format!(
                "iris makes {} from {kinds} alone, with the same",
                self.product
            );
            return refuse(
                "module",
                "system",
                format!("{error} processors on each node board"),
            );
        }
        let cables = match request.cables.is_empty() {
            true => recable(&usual, &usual_cables, modules),
            false => request.cables.clone(),
        };
        let joins = |modules: &[Module], cables: &[Cable]| {
            let mut joins: Vec<_> = cables.iter().map(|cable| joined(modules, cable)).collect();
            joins.sort();
            joins
        };
        let mut ends: Vec<_> = cables.iter().flat_map(|cable| &cable.ends).collect();
        let used = ends.len();
        ends.sort();
        ends.dedup();
        if ends.len() != used || joins(modules, &cables) != joins(&usual, &usual_cables) {
            let error = format!("iris runs {} with its standard cabling alone", self.product);
            return refuse("cable", "system", error);
        }
        let made_of = (modules.clone(), cables);
        Ok(self.configuration(iris, processor, &population, made_of))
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

    fn slot(&self, linked: bool, at: Option<&String>) -> Value {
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
                "at": at,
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

/// The C-brick the I-brick of a machine is cabled to.
fn first_c_brick<'a>(modules: &'a [Module], cables: &[Cable]) -> Option<&'a String> {
    let kind = |end: &str, kind: &str| {
        let at = end.split_once('/').map_or(end, |(at, _)| at);
        modules.iter().find(|m| m.at == at && m.kind == kind)
    };
    cables
        .iter()
        .find_map(|Cable { ends: [a, b] }| {
            kind(a, "i-brick")
                .and(kind(b, "c-brick"))
                .or_else(|| kind(b, "i-brick").and(kind(a, "c-brick")))
        })
        .map(|module| &module.at)
}

/// The two kinds of port `cable` joins, in either order: `c-brick/link`.
fn joined(modules: &[Module], cable: &Cable) -> [String; 2] {
    let mut ends = cable.ends.clone().map(|end| {
        let (at, port) = end.split_once('/').unwrap_or((&end, ""));
        let module = modules.iter().find(|m| m.at == at);
        format!("{}/{port}", module.map_or(at, |m| &m.kind))
    });
    ends.sort();
    ends
}

/// `cables`, which join the `usual` modules, between the same ones of `modules`.
fn recable(usual: &[Module], cables: &[Cable], modules: &[Module]) -> Vec<Cable> {
    let moved = |end: &String| {
        let (at, port) = end.split_once('/')?;
        let from = usual.iter().find(|m| m.at == at)?;
        let place = usual
            .iter()
            .filter(|m| m.kind == from.kind)
            .position(|m| m.at == at)?;
        let to = modules.iter().filter(|m| m.kind == from.kind).nth(place)?;
        Some(format!("{}/{port}", to.at))
    };
    let cables = cables.iter().map(|cable| cable.ends.each_ref().map(moved));
    cables
        .filter_map(|[a, b]| Some(Cable { ends: [a?, b?] }))
        .collect()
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
    let machines = MODELS.iter().map(|model| model.describe(iris));
    let configurations = MODELS.iter().flat_map(|model| {
        let processors = model.processors.iter();
        processors.flat_map(move |processor| {
            let sizes = model.populations(processor, iris);
            sizes.map(move |boards| {
                model.configuration(iris, processor, boards, model.standard(boards))
            })
        })
    });
    let module =
        |name: &str, description: &str, letter: Option<&str>, nodes: u32, ports: &[&str]| {
            json!({
                "name": name, "description": description, "letter": letter, "nodes": nodes,
                "processors": [], "ports": ports,
            })
        };
    let mut description = Description::read(
        ENGINE,
        json!({
            "machines": machines.collect::<Vec<_>>(),
            "configurations": configurations.collect::<Vec<_>>(),
            "modules": [
                module("origin200-module", "Origin 200 module", None, 1, &[]),
                module("tezro", "Tezro", None, 1, &[]),
                module("origin2000", "Origin 2000 module", None, 2, &[]),
                module("onyx2", "Onyx2 module", None, 2, &[]),
                module("c-brick", "C-brick", Some("c"), 1, &["link", "xio"]),
                module("i-brick", "I-brick", Some("i"), 0, &["a", "b"]),
                module("v-brick", "V-brick", Some("x"), 0, &["a", "b"]),
            ],
        }),
    )
    .expect("the iris description is well formed");
    description.ask = Some(Ask::for_modules(move |machine, request| {
        let model = MODELS.iter().find(|m| m.product == machine.name);
        model
            .expect("iris lists its own machines")
            .listed(iris, request)
    }));
    description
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
        assert_eq!(fill("tezro.4", 4096), Some(vec![1024; 4]));
        assert_eq!(fill("origin3200.4-4", 1536), Some(vec![512, 512, 256, 256]));
    }

    #[test]
    fn every_machine_takes_the_memory_it_offers_and_its_default() {
        for iris in [Iris::Linked, Iris::External] {
            for build in description(iris).builds {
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
            let builds = description(iris).builds;
            builds.iter().map(|build| build.id.to_string()).collect()
        };
        let (linked, external) = (ids(Iris::Linked), ids(Iris::External));
        assert!(linked.is_subset(&external));
        for (id, in_linked) in [
            ("octane2.2", true),
            ("tezro.4", true),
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
            let build = build(iris, "indigo2.1").unwrap();
            let slot = &build.graphics.as_ref().unwrap().slots[0];
            slot.offer("elan").is_some()
        };
        assert!(elan(Iris::External) && !elan(Iris::Linked));
    }

    #[test]
    fn the_exceptions_name_only_what_iris_builds() {
        let machines = description(Iris::External);
        for machine in &names().machines {
            assert!(
                machines.machine(&machine.product).is_some(),
                "{}",
                machine.product
            );
        }
        for processor in &names().processors {
            for product in &processor.products {
                let machine = machines.machine(product).unwrap();
                assert!(machine.processors.iter().any(|p| p.id == processor.id));
            }
        }
        let slots = machines.builds.iter().filter_map(|b| b.graphics.as_ref());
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
        for product in description(Iris::External).machines {
            let machines = description(Iris::External);
            let first = |builds: Vec<Build>| builds.into_iter().find(|b| b.product == product.name);
            let ours = first(machines.builds).unwrap();
            let Some(theirs) = first(qemu.builds.clone()) else {
                continue;
            };
            compared += 1;
            let product = &product.name;
            for store in &ours.stores {
                let theirs = theirs.stores.iter().find(|s| s.name == store.name);
                let theirs = theirs.expect(&store.name);
                assert_eq!(
                    (theirs.size, theirs.file()),
                    (store.size, store.file()),
                    "{product}"
                );
                assert_eq!(theirs.listed_file(), store.listed_file(), "{product}");
            }
            for line in &ours.consoles {
                let theirs = theirs.consoles.iter().find(|l| l.chardev == line.chardev);
                let theirs = theirs.expect(product);
                assert_eq!(
                    (&theirs.kind, &theirs.at),
                    (&line.kind, &line.at),
                    "{product}"
                );
            }
            for (ours, theirs) in ours.scsi_buses.iter().zip(&theirs.scsi_buses) {
                assert_eq!(
                    (&ours.bus, ours.kind == "fc-loop"),
                    (&theirs.bus, theirs.kind == "fc-loop")
                );
            }
            let clock = |s: &origami_machine::describe::Store| s.name.ends_with("-clock");
            let model = Model::of(&ours).unwrap();
            assert_eq!(
                model.shares_clock,
                theirs.stores.iter().any(clock),
                "{product}"
            );
            assert_eq!(ours.networks[0].kind, theirs.networks[0].kind);
            assert_eq!(ours.networks[0].interface, theirs.networks[0].interface);
            if let Some(graphics) = &ours.graphics {
                let slots = &theirs.graphics.as_ref().unwrap().slots;
                assert!(
                    slots.iter().any(|s| s.name == graphics.slots[0].name),
                    "{product}"
                );
            }
            // Where both have the size, it is of the same modules, as they come.
            if theirs.cpus_per_node == ours.cpus_per_node && !ours.modules.is_empty() {
                assert_eq!(
                    (&theirs.modules, &theirs.cables),
                    (&ours.modules, &ours.cables)
                );
            }
        }
        assert_eq!(compared, 11);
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
        for build in description(Iris::Linked).builds {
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

    /// One listed for QEMU has its bricks and files by location, which iris has to follow.
    #[test]
    fn a_listed_machine_runs_where_its_bricks_make_one_of_iriss_own() {
        let machines = description(Iris::External);
        let file = |modules: &str| {
            let text = format!(
                "format = 6\nproduct = \"origin3200\"\n\
                 memory_per_node = \"1024MiB\"\n{modules}"
            );
            origami_machine::MachineFile::parse(&text).unwrap().machine
        };
        let brick = |at: &str, kind: &str, nodes: &str| {
            format!("[[module]]\nat = \"{at}\"\ntype = \"{kind}\"\n{nodes}\n")
        };
        // A size iris always has is named by location too where it is listed.
        let one = brick("001c04", "c-brick", "nodes = [2]") + &brick("001i14", "i-brick", "");
        let build = machines.build(&file(&one)).unwrap();
        assert_eq!(build.stores[0].file(), "001i14-nvram0.raw");
        let cable = |a: &str, b: &str| format!("[[cable]]\nends = [\"{a}\", \"{b}\"]\n");
        let bricks = brick("002i20", "i-brick", "")
            + &brick("002c13", "c-brick", "nodes = [2]")
            + &brick("002c10", "c-brick", "nodes = [2]");
        let build = machines.build(&file(&bricks)).unwrap();
        assert_eq!(build.cpus_per_node, [2, 2]);
        assert_eq!(build.stores[0].file(), "002i20-nvram0.raw");
        assert_eq!(build.consoles[0].chardev.as_deref(), Some("002c13/l1"));
        // The console is on the C-brick the I-brick is cabled to.
        let cabled = cable("002c10/link", "002c13/link") + &cable("002i20/a", "002c10/xio");
        let build = machines.build(&file(&(bricks.clone() + &cabled))).unwrap();
        assert_eq!(build.consoles[0].chardev.as_deref(), Some("002c10/l1"));

        let error = |modules: &str| machines.build(&file(modules)).unwrap_err().to_string();
        let router = bricks.clone() + &brick("002r16", "r-brick", "");
        assert!(
            error(&router).contains("C-bricks and an I-brick"),
            "{}",
            error(&router)
        );
        let loose = bricks.clone() + &cable("002c10/link", "002c13/link");
        assert!(
            error(&loose).contains("standard cabling"),
            "{}",
            error(&loose)
        );
        let uneven = bricks.replacen("[2]", "[4]", 1);
        assert!(
            error(&uneven).contains("the same processors"),
            "{}",
            error(&uneven)
        );
    }
}
