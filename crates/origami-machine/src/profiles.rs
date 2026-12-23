use crate::describe::ProcessorOption;
use crate::vocabulary::{self, Starter};
use crate::{Build, ConfigurationId, Description, Machine, Result};
use std::collections::BTreeMap;

pub fn population(machine: &Machine) -> Vec<u32> {
    if machine.population.is_empty() {
        vec![machine.cpus_per_node; machine.nodes as usize]
    } else {
        machine.population.clone()
    }
}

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
/// names.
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

impl Starter {
    fn configuration(&self) -> ConfigurationId {
        ConfigurationId {
            arrangement: self.arrangement.clone(),
            population: self.processors.clone(),
            processor: Some(self.processor.clone()),
        }
    }

    /// The machine it creates, where the engine `machines` describes builds
    /// it.
    fn build(&self, machines: &Description) -> Option<Build> {
        self.engine
            .as_ref()
            .is_none_or(|engine| *engine == machines.engine)
            .then(|| machines.configuration(&self.configuration()))?
    }

    /// The board it fits, and the slot; None for the engine's default.
    fn board(&self) -> Option<(&str, Option<&str>)> {
        let graphics = self.graphics.first()?;
        Some((&graphics.board, graphics.slot.as_deref()))
    }
}

pub fn presets(machines: &Description) -> Vec<(String, Build)> {
    vocabulary::get()
        .starters
        .iter()
        .filter_map(|starter| Some((starter.id.clone(), starter.build(machines)?)))
        .collect()
}

/// The preset a machine of `build` with `pipes` was made from: the one whose
/// graphics product is fitted, else the one that takes the default.
pub fn preset_name(
    machines: &Description,
    build: &Build,
    pipes: &[crate::graphics::Pipe],
) -> Option<&'static str> {
    let of: Vec<_> = vocabulary::get()
        .starters
        .iter()
        .filter(|s| s.build(machines).is_some_and(|b| b.id == build.id))
        .collect();
    of.iter()
        .find(|s| {
            s.board()
                .is_some_and(|(board, _)| pipes.iter().any(|pipe| pipe.product == board))
        })
        .or_else(|| of.iter().find(|s| s.board().is_none()))
        .map(|s| s.id.as_str())
}

/// MiB per node a new machine from a preset with `build` gets unless
/// `create --memory-per-node` says otherwise.
pub fn default_memory(build: &Build) -> u32 {
    vocabulary::get()
        .default_memory_mib(&build.product)
        .filter(|mib| build.memory.accepted.contains(mib))
        .unwrap_or(build.memory.default)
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
    let found = machines.topology(topology);
    if let Some(option) = found.and_then(|t| t.processor(id)) {
        return Ok(option);
    }
    let options = found.map_or(&[][..], |t| &t.processors);
    if options.len() < 2 {
        let only = options.first().map_or("none", |option| &option.id);
        return Err(format!("{topology} has no processor module {id}, only {only}").into());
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

/// Whether a machine made from `build` (preset `name`, if it has one) has a
/// display by default; false for one that is serial only by design. A
/// description that cannot say is an error, not a headless machine.
pub fn has_default_display(
    machines: &crate::Description,
    name: &str,
    build: &crate::Build,
) -> crate::Result<bool> {
    let request = graphics_request(name, None, None, Default::default(), None);
    crate::graphics::select(machines, &build.topology, build.nodes, &request)
        .map(|pipes| !pipes.is_empty() || vocabulary::get().onboard_display(&build.product))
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
    let board = vocabulary::get().starter(name).and_then(Starter::board);
    let product = product.or(board.map(|(board, _)| board));
    // The preset's slot goes with any product, and is overridden by a slot
    // given; a machine without graphics has none.
    let slot = slot.or_else(|| {
        board
            .and_then(|(_, slot)| slot)
            .filter(|_| product != Some("none"))
    });
    crate::graphics::Request {
        product,
        slot,
        settings,
        pipes,
    }
}

/// `given` with the inputs preset `name` sets on `engine` under them: `create
/// --set` wins.
pub fn preset_inputs(
    engine: &str,
    name: &str,
    mut given: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let preset = vocabulary::get().exceptions(engine);
    for (setting, value) in preset.into_iter().flat_map(|e| e.inputs(name)) {
        given
            .entry(setting.to_string())
            .or_insert_with(|| value.to_string());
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
                vocabulary::get().starters.iter().any(|s| {
                    let id: ConfigurationId = android.configuration.parse().unwrap();
                    (&s.arrangement, &s.processors) == (&id.arrangement, &id.population)
                }),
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
        let starters = &vocabulary::get().starters;
        let found = presets(&machines);
        let missing: Vec<_> = starters
            .iter()
            .map(|s| s.id.as_str())
            .filter(|id| !found.iter().any(|(name, _)| name == id))
            .collect();
        assert_eq!(missing, ["indy", "indigo2", "octane2-iris"]);
        for starter in starters {
            assert!(
                !starter.arrangement.contains("ip59") && !starter.arrangement.starts_with("onyx4"),
                "{}",
                starter.id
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
    }

    #[test]
    fn a_preset_sets_inputs_that_create_set_overrides() {
        let given = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let plain = preset_inputs("qemu", "o2", BTreeMap::new());
        assert_eq!(plain["password-clear-input"], "1");
        assert_eq!(plain["rom-at29c040a-protection"], "disabled");
        assert_eq!(plain.len(), 4);
        let overridden = preset_inputs(
            "qemu",
            "o2",
            given(&[("password-clear-input", "0"), ("x", "y")]),
        );
        assert_eq!(overridden["password-clear-input"], "0");
        assert_eq!(overridden["x"], "y");
        assert_eq!(overridden.len(), 5);
        // A preset with no inputs adds none.
        assert!(preset_inputs("qemu", "fuel-1", BTreeMap::new()).is_empty());
        // The inputs satisfy what the machine list requires of the O2.
        let machines = crate::test_machines();
        let build = &preset(&machines, "o2").unwrap();
        crate::settings::validate(&machines, build, &plain).unwrap();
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
