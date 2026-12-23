use crate::describe::ProcessorOption;
use crate::{Build, ConfigurationId, Description, Machine, Result};
use std::collections::BTreeMap;

pub fn population(machine: &Machine) -> Vec<u32> {
    if machine.population.is_empty() {
        vec![machine.cpus_per_node; machine.nodes as usize]
    } else {
        machine.population.clone()
    }
}

pub struct Profile {
    pub id: &'static str,
    /// The configuration the preset creates, as a [`ConfigurationId`] spells
    /// it.
    pub configuration: &'static str,
    /// The engine a machine made from the preset starts on; None for any that
    /// can build it.
    pub engine: Option<&'static str>,
    /// The graphics product a machine gets unless `create --graphics` names
    /// another; None for the topology's description default, which is no
    /// graphics where it has no default pipe.
    pub graphics: Option<&'static str>,
    /// The slot for that product; None for the description's choice.
    pub slot: Option<&'static str>,
    /// Machine inputs the preset sets unless `create --set` gives them. They
    /// fill inputs the machine list marks required and gives no default.
    pub settings: &'static [(&'static str, &'static str)],
}

const fn profile(
    id: &'static str,
    configuration: &'static str,
    graphics: Option<&'static str>,
    slot: Option<&'static str>,
) -> Profile {
    Profile {
        id,
        configuration,
        engine: None,
        graphics,
        slot,
        settings: &[],
    }
}

/// `profile` with machine inputs of its own.
const fn with_settings(
    profile: Profile,
    settings: &'static [(&'static str, &'static str)],
) -> Profile {
    Profile {
        settings,
        ..profile
    }
}

/// `profile` for one engine.
const fn on(engine: &'static str, profile: Profile) -> Profile {
    Profile {
        engine: Some(engine),
        ..profile
    }
}

/// The O2 board inputs the machine list requires and leaves open, because
/// the hardware's values are unknown. These are the values an O2 was booted
/// to IRIX with, not measurements: the password clear input at 1, and the ROM
/// part unprotected with both boot blocks unlocked.
const O2_BOARD: &[(&str, &str)] = &[
    ("password-clear-input", "1"),
    ("rom-at29c040a-protection", "disabled"),
    ("rom-at29c040a-lower-lock", "unlocked"),
    ("rom-at29c040a-upper-lock", "unlocked"),
];

pub const STARTERS: &[Profile] = &[
    profile("indy", "indy.1", None, None),
    profile("indigo2", "indigo2.1", None, None),
    // Both engines build the Octane2, so its presets say which they start on.
    on("iris", profile("octane2-iris", "octane2.1", None, None)),
    profile("origin200-1", "origin200.1.r10000-180mhz-1mb", None, None),
    profile("origin200-2", "origin200.2.r10000-180mhz-1mb", None, None),
    profile(
        "origin200-dual",
        "origin200-dual.2-2.r10000-180mhz-1mb",
        None,
        None,
    ),
    // The two-CPU Origin 200 desktop, set up for a RAD4 install.
    profile(
        "origin200-rad4",
        "origin200.2.r10000-180mhz-1mb",
        Some("rad4"),
        None,
    ),
    profile("origin2000-8", "origin2000-rack.2-2-2-2", None, None),
    // io3, where Origin 2000 IMPACT boards were captured and the IRIX
    // graphics disks were installed.
    profile(
        "origin2000-impact",
        "origin2000-deskside.2",
        Some("si"),
        Some("io3"),
    ),
    profile("origin300-2", "origin300.2", None, None),
    profile("origin3200", "origin3200.4-4.r12000-400mhz-8mb", None, None),
    profile(
        "origin3400",
        "origin3400.4-4-4-4.r12000-400mhz-8mb",
        None,
        None,
    ),
    profile("origin3900", "origin3900-ip53.4-4-4-4", None, None),
    profile(
        "origin200-impact",
        "origin200-gigachannel.1.r10000-180mhz-1mb",
        Some("si"),
        None,
    ),
    profile("octane-impact", "octane.1", Some("si"), None),
    on(
        "qemu",
        profile("octane2-impact", "octane2.1", Some("si"), None),
    ),
    on("qemu", profile("octane2-vpro", "octane2.1", None, None)),
    profile("onyx2-infinite-reality", "onyx2-deskside.2-2", None, None),
    // One node with its rack graphics module: the default InfiniteReality3.
    profile("onyx2-rack-infinite-reality", "onyx2-rack.1", None, None),
    profile("fuel-1", "fuel.1", None, None),
    // The R10000 O2. The description's R12000 O2+ is a separate configuration.
    with_settings(profile("o2", "o2.1", None, None), O2_BOARD),
    // The captured Onyx 350 module: four CPUs and its VPro at widget 12.
    profile("onyx350", "onyx350-ip53.4", Some("v12"), None),
    // Two C-bricks, an I-brick and the V-brick's VPro V12, its only pipe.
    profile(
        "onyx3000-vpro",
        "onyx3000.4-4.r12000-400mhz-8mb",
        None,
        None,
    ),
    // Four C-bricks and the fitted G-brick pipe's InfiniteReality3, on the
    // DG5-2 display generator. The topology fits one pipe of its four cabled.
    profile(
        "onyx3400-infinite-reality",
        "onyx3400-ir.4-4-4-4",
        None,
        None,
    ),
    // A four-CPU Tezro tower. Its topology has no default pipe, so the
    // preset names the V12 and the PIC widget it sits on.
    profile(
        "tezro",
        "tezro-ip53.4.r16000-700mhz-4mb",
        Some("v12"),
        Some("widget-12"),
    ),
];

/// An engine's configuration that the Android app runs, with the product and
/// topology a machine made from it stores.
#[derive(Debug)]
pub struct AndroidConfiguration {
    pub engine: &'static str,
    pub configuration: &'static str,
    pub product: &'static str,
    pub topology: &'static str,
}

/// The configurations the Android app creates and starts. Each is one a starter
/// profile names.
pub const ANDROID_CONFIGURATIONS: &[AndroidConfiguration] = &[
    AndroidConfiguration {
        engine: "iris",
        configuration: "indy.1",
        product: "indy",
        topology: "indy",
    },
    AndroidConfiguration {
        engine: "qemu",
        configuration: "octane2.1",
        product: "octane2",
        topology: "octane2",
    },
];

impl Profile {
    fn configuration(&self) -> ConfigurationId {
        self.configuration.parse().expect("a preset names one")
    }

    /// The machine the preset creates, where the engine `machines` describes
    /// builds it.
    fn build(&self, machines: &Description) -> Option<Build> {
        self.engine
            .is_none_or(|engine| engine == machines.engine)
            .then(|| machines.configuration(&self.configuration()))?
    }
}

pub fn presets(machines: &Description) -> Vec<(String, Build)> {
    STARTERS
        .iter()
        .filter_map(|profile| Some((profile.id.to_string(), profile.build(machines)?)))
        .collect()
}

/// The preset a machine of `build` with `pipes` was made from: the one whose
/// graphics product is fitted, else the one that takes the default.
pub fn preset_name(
    machines: &Description,
    build: &Build,
    pipes: &[crate::graphics::Pipe],
) -> Option<&'static str> {
    let of: Vec<_> = STARTERS
        .iter()
        .filter(|p| p.build(machines).is_some_and(|b| b.id == build.id))
        .collect();
    of.iter()
        .find(|p| {
            p.graphics
                .is_some_and(|g| pipes.iter().any(|f| f.product == g))
        })
        .or_else(|| of.iter().find(|p| p.graphics.is_none()))
        .map(|p| p.id)
}

/// An Origin 200 starts with this much memory per node, not the 64 MiB the
/// catalogue lists first: IRIX 6.5 on 64 MiB has little left for a user.
const ORIGIN200_MEMORY_MIB: u32 = 256;

/// MiB per node a new machine from a preset with `build` gets unless
/// `create --memory-per-node` says otherwise.
pub fn default_memory(build: &Build) -> u32 {
    if build.product == "origin200" {
        ORIGIN200_MEMORY_MIB
    } else {
        build.memory.default
    }
}

/// The processor modules `topology` takes, where there is a choice.
pub fn processor_options<'a>(machines: &'a Description, topology: &str) -> &'a [ProcessorOption] {
    machines
        .topology(topology)
        .map(|t| t.processors.as_slice())
        .filter(|options| options.len() > 1)
        .unwrap_or_default()
}

pub fn processor_option<'a>(
    machines: &'a Description,
    topology: &str,
    id: &str,
) -> Result<&'a ProcessorOption> {
    let options = machines
        .topology(topology)
        .map_or(&[][..], |t| &t.processors);
    if let Some(found) = options.iter().find(|option| option.id == id) {
        return Ok(found);
    }
    if options.len() < 2 {
        return Err(format!("{topology} offers no processor choice").into());
    }
    let ids: Vec<_> = options.iter().map(|o| o.id.as_str()).collect();
    Err(format!(
        "{topology} has no processor module {id}; choose {}",
        ids.join(", ")
    )
    .into())
}

/// The machine like `build` but fitting module `id`. A module that comes with
/// one CPU count only sets each node's.
pub fn with_processor(machines: &Description, build: &Build, id: &str) -> Result<Build> {
    let option = processor_option(machines, &build.topology, id)?;
    let topology = machines
        .topology(&build.topology)
        .ok_or("no such topology")?;
    let populations = topology.populations_of(option);
    let mut population = build.cpus_per_node.clone();
    let counts: std::collections::BTreeSet<u32> = populations.iter().flatten().copied().collect();
    if !population.iter().all(|count| counts.contains(count)) {
        if let (1, Some(count)) = (counts.len(), counts.first()) {
            population.fill(*count);
        }
    }
    configuration(machines, build, &population, id).ok_or_else(|| {
        format!(
            "{} does not offer {id} with {population:?} CPUs per node",
            build.topology
        )
        .into()
    })
}

/// The machine like `build` but with `nodes` nodes, each holding the CPUs the
/// first node of `build` holds.
pub fn with_nodes(machines: &Description, build: &Build, nodes: u32) -> Result<Build> {
    let population = vec![build.cpus_per_node[0]; nodes as usize];
    configuration(machines, build, &population, &build.processor.id).ok_or_else(|| {
        format!(
            "{} does not offer {nodes} nodes of {} CPUs",
            build.topology, build.cpus_per_node[0]
        )
        .into()
    })
}

fn configuration(
    machines: &Description,
    build: &Build,
    population: &[u32],
    processor: &str,
) -> Option<Build> {
    machines.configuration(&ConfigurationId {
        arrangement: build.topology.clone(),
        population: population.to_vec(),
        processor: Some(processor.into()),
    })
}

/// The preset named `name`.
pub fn starter(name: &str) -> Option<&'static Profile> {
    STARTERS.iter().find(|profile| profile.id == name)
}

/// Whether a machine made from `build` (preset `name`, if it has one) has a
/// graphics pipe by default; false for one that is serial only by design. A
/// description that cannot say is an error, not a headless machine.
pub fn has_default_display(
    machines: &crate::Description,
    name: &str,
    build: &crate::Build,
) -> crate::Result<bool> {
    let request = graphics_request(name, None, None, Default::default(), None);
    crate::graphics::select(machines, &build.topology, build.nodes, &request)
        .map(|pipes| !pipes.is_empty() || crate::graphics::built_in(&build.topology))
}

/// The graphics request a preset makes, with `product`, `slot` and
/// `settings` from the command line in place of its own.
pub fn graphics_request<'a>(
    name: &str,
    product: Option<&'a str>,
    slot: Option<&'a str>,
    settings: BTreeMap<String, String>,
    pipes: Option<u32>,
) -> crate::graphics::Request<'a> {
    let profile = starter(name);
    let product = product.or(profile.and_then(|p| p.graphics));
    // The preset's slot goes with any product, and is overridden by a slot
    // given; a machine without graphics has none.
    let slot = slot.or_else(|| {
        profile
            .and_then(|p| p.slot)
            .filter(|_| product != Some("none"))
    });
    crate::graphics::Request {
        product,
        slot,
        settings,
        pipes,
    }
}

/// `given` with the inputs preset `name` sets under them: `create --set` wins.
pub fn preset_inputs(name: &str, mut given: BTreeMap<String, String>) -> BTreeMap<String, String> {
    for (setting, value) in starter(name).map_or(&[][..], |profile| profile.settings) {
        given
            .entry((*setting).to_string())
            .or_insert_with(|| (*value).to_string());
    }
    given
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{preset, MachineFile, Network};

    fn file(o: &Build) -> MachineFile {
        MachineFile {
            format: crate::MACHINE_FORMAT,
            machine: Machine {
                model: o.product.clone(),
                topology: Some(o.topology.clone()),
                population: o.cpus_per_node.clone(),
                inputs: BTreeMap::new(),
                nodes: o.nodes,
                cpus_per_node: o.cpus_per_node[0],
                processor: None,
                memory_per_node: format!("{}MiB", o.memory.default),
                console: None,
                rtc: None,
            },
            identity: None,
            network: Network::default(),
            pipe: vec![],
            drive: vec![],
            board: vec![],
            part: vec![],
            share: vec![],
            port: vec![],
            firmware: None,
            firstboot: None,
            engine: crate::model::EngineChoice::qemu(&[]),
        }
    }

    #[test]
    fn every_android_offering_is_one_a_starter_names() {
        for android in ANDROID_CONFIGURATIONS {
            assert!(
                STARTERS
                    .iter()
                    .any(|p| p.configuration == android.configuration),
                "{}",
                android.configuration
            );
        }
    }

    #[test]
    fn presets_name_offerings_on_the_ip53_boards() {
        let machines = crate::test_machines();
        for (name, id) in [
            ("tezro", "tezro-ip53.4.r16000-700mhz-4mb"),
            ("onyx350", "onyx350-ip53.4"),
            ("origin3900", "origin3900-ip53.4-4-4-4"),
        ] {
            assert_eq!(preset(&machines, name).unwrap().id, id, "{name}");
        }
        // Every preset names a configuration the machine list has, except the
        // ones only iris offers, and no preset fits an IP59 board or the
        // Onyx 4.
        let iris_only = STARTERS
            .iter()
            .filter(|p| matches!(p.id, "indy" | "indigo2" | "octane2-iris"))
            .count();
        assert_eq!(presets(&machines).len(), STARTERS.len() - iris_only);
        for profile in STARTERS {
            assert!(
                !profile.configuration.contains("ip59")
                    && !profile.configuration.starts_with("onyx4"),
                "{}",
                profile.id
            );
        }
        // A machine finds its configuration by what it stores, and the IP59 Tezro
        // is a topology of its own.
        let tezro = &preset(&machines, "tezro").unwrap();
        let mut f = file(tezro);
        assert_eq!(machines.build(&f.machine).unwrap().id, tezro.id);
        f.machine.topology = Some("tezro-ip59".into());
        let on59 = machines.build(&f.machine).unwrap();
        assert_eq!(on59.id, "tezro-ip59.4");
        assert_eq!(on59.processor.id, "r16000-1000mhz-16mb");
        // The renamed topology is told where it went.
        f.machine.topology = Some("tezro".into());
        let error = machines.build(&f.machine).unwrap_err().to_string();
        assert!(error.contains("tezro-ip53"), "{error}");
    }

    #[test]
    fn a_serial_only_preset_has_no_default_display_and_others_have_one() {
        let machines = crate::test_machines();
        for (name, display) in [
            ("origin200-1", false),
            ("origin200-rad4", true),
            ("fuel-1", true),
            ("o2", true),
        ] {
            let build = &preset(&machines, name).unwrap();
            assert_eq!(
                has_default_display(&machines, name, build).unwrap(),
                display,
                "{name}"
            );
        }
        // Every configuration the description lists can say, with or without a preset.
        for build in &machines.configurations() {
            let preset = presets(&machines)
                .into_iter()
                .find(|(_, o)| o.id == build.id)
                .map_or(String::new(), |(name, _)| name);
            has_default_display(&machines, &preset, build)
                .unwrap_or_else(|e| panic!("{}: {e}", build.id));
        }
        assert_eq!(crate::listing::machine_name("origin200"), "Origin 200");
        assert_eq!(crate::listing::machine_name("unheard-of"), "unheard-of");
    }

    #[test]
    fn a_preset_sets_inputs_that_create_set_overrides() {
        let given = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let plain = preset_inputs("o2", BTreeMap::new());
        assert_eq!(plain["password-clear-input"], "1");
        assert_eq!(plain["rom-at29c040a-protection"], "disabled");
        assert_eq!(plain.len(), 4);
        let overridden = preset_inputs("o2", given(&[("password-clear-input", "0"), ("x", "y")]));
        assert_eq!(overridden["password-clear-input"], "0");
        assert_eq!(overridden["x"], "y");
        assert_eq!(overridden.len(), 5);
        // A preset with no inputs adds none.
        assert!(preset_inputs("fuel-1", BTreeMap::new()).is_empty());
        // The inputs satisfy what the machine list requires of the O2.
        let machines = crate::test_machines();
        let build = &preset(&machines, "o2").unwrap();
        crate::settings::validate(&machines, build, &plain).unwrap();
    }

    #[test]
    fn origin200_rad4_is_origin200_2_with_rad4_graphics() {
        let (rad4, headless) = (
            starter("origin200-rad4").unwrap(),
            starter("origin200-2").unwrap(),
        );
        assert_eq!(rad4.configuration, headless.configuration);
        assert_eq!(rad4.graphics, Some("rad4"));
        for name in ["origin200-1", "origin200-2", "origin200-dual"] {
            assert_eq!(starter(name).unwrap().graphics, None, "{name}");
        }
    }

    #[test]
    fn origin200_presets_start_with_256_mib() {
        let machines = crate::test_machines();
        for name in [
            "origin200-1",
            "origin200-2",
            "origin200-dual",
            "origin200-rad4",
            "origin200-impact",
        ] {
            let build = &preset(&machines, name).unwrap();
            assert_eq!(default_memory(build), 256, "{name}");
            assert!(build.memory.accepted.contains(&256), "{name}");
        }
        // Other machines keep the description's default.
        for name in ["origin2000-8", "octane2-vpro", "fuel-1"] {
            let build = &preset(&machines, name).unwrap();
            assert_eq!(default_memory(build), build.memory.default, "{name}");
        }
    }
}
