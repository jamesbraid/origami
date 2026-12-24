use crate::describe::ProcessorOption;
use crate::describe::{MachineType, Request};
use crate::vocabulary::{self, Starter};
use crate::{Build, Description, Result};
use std::collections::BTreeMap;

/// An engine's configuration that the Android app runs, with the product a
/// machine made from it stores.
#[derive(Debug)]
pub struct AndroidConfiguration {
    pub engine: &'static str,
    pub configuration: &'static str,
    pub product: &'static str,
}

/// The configurations the Android app creates and starts. Each is one a starter
/// names.
pub const ANDROID_CONFIGURATIONS: &[AndroidConfiguration] = &[
    AndroidConfiguration {
        engine: "iris",
        configuration: "indy.1",
        product: "indy",
    },
    AndroidConfiguration {
        engine: "qemu",
        configuration: "octane2.1",
        product: "octane2",
    },
];

impl Starter {
    pub fn request(&self) -> Request {
        Request {
            product: self.product.clone(),
            population: self.processors.clone(),
            processor: Some(self.processor.clone()),
            modules: self.modules.clone(),
            cables: vec![],
        }
    }

    /// The machine it creates, where the engine `machines` describes builds
    /// it.
    fn build(&self, machines: &Description) -> Option<Build> {
        let engine = self.engine.as_ref();
        engine
            .is_none_or(|engine| *engine == machines.engine)
            .then(|| machines.find(&self.request()).ok())?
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

/// The processor modules `product` takes, where there is a choice.
pub fn processor_options<'a>(machines: &'a Description, product: &str) -> &'a [ProcessorOption] {
    machines
        .machine(product)
        .map(|machine| machine.processors.as_slice())
        .filter(|options| options.len() > 1)
        .unwrap_or_default()
}

/// Why `machine` does not take the processor module `id`.
pub(crate) fn no_processor(machine: &MachineType, id: &str) -> String {
    let ids: Vec<_> = machine.processors.iter().map(|o| o.id.as_str()).collect();
    let name = &machine.name;
    match ids.as_slice() {
        [] | [_] => format!("{name} has no processor module {id}, only {}", ids.concat()),
        _ => format!(
            "{name} has no processor module {id}; choose {}",
            ids.join(", ")
        ),
    }
}

/// The machine like `build` but fitting module `id`. A module that comes with
/// one CPU count only sets each node's.
pub fn with_processor(machines: &Description, build: &Build, id: &str) -> Result<Build> {
    let machine = machines.machine(&build.product);
    let machine = machine.ok_or("no such machine")?;
    let ours = |id| vocabulary::get().processor_id(id, &build.product);
    let mut options = machine.processors.iter();
    let option = options.find(|option| option.id == id || ours(&option.id) == ours(id));
    let option = option.ok_or_else(|| no_processor(machine, id))?;
    let mut request = build.request();
    request.processor = Some(option.id.clone());
    if let [only] = option.cpus_per_node[..] {
        for count in request.counts_mut() {
            *count = only;
        }
    }
    machines.find(&request).map_err(crate::describe::join)
}

/// The machine like `build` but with `nodes` nodes, each holding the CPUs the
/// first node of `build` holds.
pub fn with_nodes(machines: &Description, build: &Build, nodes: u32) -> Result<Build> {
    let mut request = build.request();
    request.population = vec![build.cpus_per_node[0]; nodes as usize];
    machines.find(&request).map_err(crate::describe::join)
}

/// Whether a machine made from `build` (preset `name`, if it has one) has a
/// display by default; false for one that is serial only by design. A
/// description that cannot say is an error, not a headless machine.
pub fn has_default_display(name: &str, build: &Build) -> Result<bool> {
    let request = graphics_request(name, None, None, Default::default(), None);
    crate::graphics::select(build, &request)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::describe::ConfigurationId;
    use crate::{preset, Machine};

    #[test]
    fn every_android_offering_is_one_a_starter_names() {
        for android in ANDROID_CONFIGURATIONS {
            assert!(
                vocabulary::get().starters.iter().any(|s| {
                    let id: ConfigurationId = android.configuration.parse().unwrap();
                    (&s.product, &s.processors) == (&id.product, &id.population)
                }),
                "{}",
                android.configuration
            );
        }
    }

    #[test]
    fn presets_name_the_ip53_boards_where_a_product_has_two() {
        let machines = crate::test_machines();
        for (name, id) in [
            ("tezro", "tezro.4"),
            ("onyx350", "onyx350.4"),
            ("origin3900", "origin3900.4-4-4-4"),
        ] {
            assert_eq!(preset(&machines, name).unwrap().id, id, "{name}");
        }
        // Every preset names a machine the engine has, except the ones only
        // iris offers.
        let starters = &vocabulary::get().starters;
        let found = presets(&machines);
        let missing: Vec<_> = starters
            .iter()
            .map(|s| s.id.as_str())
            .filter(|id| !found.iter().any(|(name, _)| name == id))
            .collect();
        assert_eq!(missing, ["indy", "indigo2", "octane2-iris"]);
        // A machine finds its configuration by what it stores.
        let mut tezro = Machine {
            product: "tezro".into(),
            nodes: vec![4],
            ..Default::default()
        };
        assert_eq!(machines.build(&tezro).unwrap().id, "tezro.4");
        tezro.processor = Some("r16000-1000mhz-16mb".into());
        let on59 = machines.build(&tezro).unwrap();
        assert_eq!(on59.id, "tezro.4.r16000-1000mhz-16mb");
        tezro.product = "tezro-ip53".into();
        let error = machines.build(&tezro).unwrap_err().to_string();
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
            assert_eq!(has_default_display(name, build).unwrap(), display, "{name}");
        }
        // Every configuration the description lists can say, with or without a preset.
        for build in &machines.builds {
            let preset = presets(&machines)
                .into_iter()
                .find(|(_, o)| o.id == build.id)
                .map_or(String::new(), |(name, _)| name);
            has_default_display(&preset, build).unwrap_or_else(|e| panic!("{}: {e}", build.id));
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
