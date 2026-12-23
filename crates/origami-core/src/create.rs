//! Creating a machine from a [`MachineSpec`].

use crate::change::apply_changes;
use crate::spec::{MachineSpec, ProductRequest};
use crate::{Change, Report};
use origami_engine::{Engine, EngineStores};
use origami_machine::describe::{Firmware, Topology};
use origami_machine::{
    graphics, listing, nvram, preset, profiles, read_machine, validate_create_inputs, vocabulary,
    write_machine, Build, ConfigurationId, Description, Identity, MachineCreateOptions,
    MachineInit, Result,
};
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

/// Create the machine `spec` describes. Validates the whole request before
/// it downloads firmware or writes anything, and leaves no directory behind
/// when it fails.
pub fn create(engine: &dyn Engine, spec: &MachineSpec) -> Result<Report> {
    let machines = engine.describe()?;
    let preset_offer = preset(&machines, &spec.preset)?;
    create_from(engine, &machines, spec, &preset_offer)
}

/// Create the machine `request` describes on the first of `engines` that can
/// build it, with everything else as `spec` says; its preset is not read.
pub fn create_product(
    engines: &[&dyn Engine],
    spec: &MachineSpec,
    request: &ProductRequest,
) -> Result<Report> {
    let described: Vec<_> = engines
        .iter()
        .map(|engine| (*engine, engine.describe()))
        .collect();
    let known: Vec<_> = described
        .iter()
        .filter_map(|(_, machines)| machines.as_ref().ok())
        .collect();
    if known.is_empty() {
        let errors = described.iter().filter_map(|(_, m)| m.as_ref().err());
        let errors: Vec<_> = errors.map(ToString::to_string).collect();
        return Err(errors.join("\n").into());
    }
    let arrangement = arrangement(&known, request)?;
    let mut spec = MachineSpec {
        preset: String::new(),
        ..spec.clone()
    };
    let given = std::mem::take(&mut spec.settings);
    let mut refusals = vec![];
    for (engine, machines) in &described {
        let id = engine.info().id;
        let resolved = machines.as_ref().map_err(ToString::to_string);
        let resolved = resolved.and_then(|machines| {
            spec.settings = starter_inputs(&id, arrangement, given.clone());
            configuration(machines, arrangement, &spec, request)
                .and_then(|build| Ok((machines, plan(machines, &spec, &build)?.offer, build)))
                .map_err(|error| error.to_string())
        });
        match resolved {
            Ok((machines, whole, build)) => {
                let mut report = create_from(*engine, machines, &spec, &build)?;
                report.detail(format!("{}, on {id}", listing::build_label(&whole)));
                return Ok(report);
            }
            Err(error) => refusals.push(format!("{id} cannot build it: {error}")),
        }
    }
    Err(refusals.join("\n").into())
}

/// The arrangement `request` names, or the product's usual one, where any
/// engine builds it.
fn arrangement<'a>(known: &[&'a Arc<Description>], request: &ProductRequest) -> Result<&'a str> {
    let product = &request.product;
    let topologies = || known.iter().flat_map(|machines| &machines.topologies);
    let mut offered: Vec<&str> = vec![];
    for topology in topologies().filter(|t| t.product() == product) {
        if !offered.contains(&&*topology.name) {
            offered.push(&topology.name);
        }
    }
    if offered.is_empty() {
        let mut products: Vec<_> = topologies().map(|t| t.product()).collect();
        products.sort_unstable();
        products.dedup();
        let product_needs = |product: &str| {
            let usual = vocabulary::get().arrangement(product, None);
            let usual = usual.map(|usual| usual.id.as_str());
            let mut ways = known.iter().filter_map(|machines| {
                let mut own = machines
                    .topologies
                    .iter()
                    .filter(|t| t.product() == product);
                let topology = match usual {
                    Some(usual) => own.find(|t| t.name == usual),
                    None => own.next(),
                };
                Some(needs(machines, topology?))
            });
            let first = ways.next().unwrap_or_default();
            // Another engine may build it with nothing given.
            match first.is_empty() || ways.any(|needs| needs.is_empty()) {
                true => product.to_owned(),
                false => format!("{product} ({first})"),
            }
        };
        let products: Vec<_> = products.into_iter().map(product_needs).collect();
        let products = products.join(", ");
        let error = format!("no engine here builds the product {product}; choose {products}");
        let error = known.iter().fold(error, |error, machines| {
            machines.with_absent_programs(error)
        });
        return Err(error.into());
    }
    let usual = vocabulary::get().arrangement(product, None);
    let wanted = request.arrangement.as_deref();
    let wanted = wanted.or(usual.map(|usual| usual.id.as_str()));
    let found = wanted.map_or(Some(&offered[0]), |id| offered.iter().find(|t| **t == id));
    found.copied().ok_or_else(|| {
        let wanted = wanted.unwrap_or_default();
        let offered = offered.join(", ");
        format!("no engine here builds the {product} arrangement {wanted}; choose {offered}").into()
    })
}

/// The images among `firmware` that a machine needs and nobody can download.
pub(crate) fn undownloadable(firmware: &[Firmware]) -> Vec<&Firmware> {
    let proms = origami_machine::assets::manifest();
    let supplied = |kind: &str| proms.as_ref().is_ok_and(|proms| proms.get(kind).is_ok());
    let missing = firmware.iter().filter(|f| f.required && !supplied(&f.kind));
    missing.collect()
}

/// What `create` must be given to make a plain `topology`; empty for nothing.
fn needs(machines: &Description, topology: &Topology) -> String {
    let mut needs: Vec<_> = undownloadable(&topology.firmware)
        .into_iter()
        .map(|image| match &*image.name {
            "io-prom" => "--io-prom".to_owned(),
            _ => "--prom".to_owned(),
        })
        .collect();
    let given = starter_inputs(&machines.engine, &topology.name, BTreeMap::new());
    let usual = MachineSpec::new("", "");
    let usual = configuration(machines, &topology.name, &usual, &Default::default());
    let settings = usual.map(|build| build.settings).unwrap_or_default();
    needs.extend(
        settings
            .iter()
            .filter(|s| s.required && s.default.is_none() && !given.contains_key(&s.name))
            .map(|setting| format!("--set {}", setting.name)),
    );
    match needs.is_empty() {
        true => String::new(),
        false => format!("needs {}", needs.join(" and ")),
    }
}

/// The inputs a starter with this arrangement sets on the engine, under
/// `given`.
fn starter_inputs(
    engine: &str,
    arrangement: &str,
    given: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let starters = vocabulary::get().starters.iter();
    starters
        .filter(|starter| starter.arrangement == arrangement)
        .fold(given, |given, starter| {
            profiles::preset_inputs(engine, &starter.id, given)
        })
}

fn configuration(
    machines: &Description,
    arrangement: &str,
    spec: &MachineSpec,
    request: &ProductRequest,
) -> Result<Build> {
    let topology = machines
        .topology(arrangement)
        .ok_or_else(|| format!("it has no {arrangement}"))?;
    let processor = match &spec.processor {
        Some(id) => profiles::processor_option(machines, arrangement, id)?,
        None => topology.default_processor()?,
    };
    let offered = topology.populations_of(processor);
    let population = request.processors.as_ref().or(offered.first());
    let population = population.cloned().unwrap_or_default();
    let id = ConfigurationId {
        arrangement: arrangement.into(),
        population,
        processor: Some(processor.id.clone()),
    };
    machines.configuration(&id).ok_or_else(|| {
        let spell = |population: &Vec<u32>| {
            let counts: Vec<_> = population.iter().map(u32::to_string).collect();
            counts.join(",")
        };
        let offered: Vec<_> = offered.iter().map(spell).collect();
        format!(
            "{arrangement} with {} does not take the processors {}; choose {}",
            processor.id,
            spell(&id.population),
            offered.join(" or ")
        )
        .into()
    })
}

/// [`create`] for a machine that starts from `preset_offer`; `spec.preset`
/// only names the graphics and settings a preset adds, and may name none.
pub(crate) fn create_from(
    engine: &dyn Engine,
    machines: &origami_machine::Description,
    spec: &MachineSpec,
    preset_offer: &Build,
) -> Result<Report> {
    create_from_inner(engine, machines, spec, preset_offer, false)
}

pub(crate) fn create_from_reserved(
    engine: &dyn Engine,
    machines: &origami_machine::Description,
    spec: &MachineSpec,
    preset_offer: &Build,
) -> Result<Report> {
    create_from_inner(engine, machines, spec, preset_offer, true)
}

/// A request resolved against one engine's description.
struct Plan {
    offer: Build,
    /// Whether the pipes needed more nodes than were asked for.
    nodes_added: bool,
    pipes: Vec<graphics::Pipe>,
    inputs: BTreeMap<String, String>,
}

fn plan(machines: &Description, spec: &MachineSpec, preset_offer: &Build) -> Result<Plan> {
    let offer = match &spec.processor {
        Some(processor) => profiles::with_processor(machines, preset_offer, processor)?,
        None => preset_offer.clone(),
    };
    let request = profiles::graphics_request(
        &spec.preset,
        spec.graphics.product.as_deref(),
        spec.graphics.slot.as_deref(),
        spec.graphics.settings.clone(),
        spec.graphics.pipes,
    );
    // A pipe may sit on a node board the preset does not have, as the second
    // pipe of an Onyx2 rack does. That machine gets the nodes the pipes need,
    // with the CPUs per node the preset has.
    let for_pipes = graphics::record(machines, &offer.topology)
        .zip(spec.graphics.pipes)
        .map(|(record, pipes)| graphics::nodes_for_pipes(record, pipes))
        .filter(|nodes| *nodes > offer.nodes);
    let wanted = for_pipes.into_iter().chain(spec.nodes).max();
    let (offer, nodes_added) = match wanted {
        Some(nodes) if nodes > offer.nodes => (
            profiles::with_nodes(machines, &offer, nodes)?,
            for_pipes.is_some(),
        ),
        _ => (offer, false),
    };
    let pipes = graphics::select(machines, &offer.topology, offer.nodes, &request)?;
    let inputs = origami_machine::settings::resolve(
        machines,
        &offer,
        profiles::preset_inputs(&machines.engine, &spec.preset, spec.settings.clone()),
    )?;
    origami_machine::validate_create_settings(
        &offer,
        spec.memory_per_node_mib,
        spec.identity.mac.as_deref(),
    )?;
    Ok(Plan {
        offer,
        nodes_added,
        pipes,
        inputs,
    })
}

fn create_from_inner(
    engine: &dyn Engine,
    machines: &origami_machine::Description,
    spec: &MachineSpec,
    preset_offer: &Build,
    reserved: bool,
) -> Result<Report> {
    let Plan {
        offer,
        nodes_added,
        pipes,
        inputs,
    } = plan(machines, spec, preset_offer)?;
    let pipe_count = pipes.len();
    if !reserved {
        validate_create_inputs(
            &spec.dir,
            &offer,
            spec.memory_per_node_mib,
            spec.identity.mac.as_deref(),
        )?;
    }
    if let Some(emu_id) = spec.identity.emu_id {
        origami_machine::emu_id::check_range(emu_id)?;
    }
    // Check the engine's tools before any download that would consume them.
    engine.preflight_create()?;
    let firmware = engine.firmware(
        &offer,
        spec.firmware.boot_prom.as_deref(),
        spec.firmware.io_prom.as_deref(),
    )?;
    // Held until machine.toml is written, so a second create rescans the
    // siblings only after this emu-id is on disk.
    let emu_ids = origami_machine::emu_id::lock(&spec.dir)?;
    let emu_id = origami_machine::emu_id::assign(
        machines,
        &spec.dir,
        &offer,
        spec.identity.emu_id,
        spec.identity.mac.is_none(),
    )?;
    let mac = origami_machine::mac::assign(
        machines,
        &spec.dir,
        &offer,
        spec.identity.mac.as_deref(),
        Some(emu_id),
    )?;
    let initial_network = spec
        .network
        .as_ref()
        .filter(|network| network.mode == crate::NetworkMode::None)
        .map(|_| origami_machine::Network {
            mode: "none".into(),
            ..Default::default()
        });
    let create_configured = if reserved {
        origami_machine::create_configured_in_reserved_dir
    } else {
        origami_machine::create_configured_with_network
    };
    create_configured(
        &spec.dir,
        &offer,
        &MachineInit {
            stores: &EngineStores(engine),
            boot_prom: &firmware.boot_prom,
            io_prom: firmware.io_prom.as_deref(),
        },
        MachineCreateOptions {
            memory_per_node: spec.memory_per_node_mib,
            identity: mac.map(|mac| Identity::new(&mac, Some(emu_id))),
            pipes,
            inputs,
            network: initial_network,
        },
    )?;
    drop(emu_ids);
    // A machine that can have graphics but has none shows nothing on the
    // PROM's default console.
    let headless = pipe_count == 0 && graphics::record(machines, &offer.topology).is_some();
    let console = if headless {
        match prefer_serial_console(&spec.dir, &offer) {
            Ok(console) => Some(console),
            Err(error) => {
                if !reserved {
                    let _ = fs::remove_dir_all(&spec.dir);
                }
                return Err(error);
            }
        }
    } else {
        None
    };
    let mut changes: Vec<Change> = spec
        .network
        .iter()
        .cloned()
        .map(Change::SetNetwork)
        .collect();
    changes.extend(spec.drives.iter().cloned().map(Change::AttachDrive));
    if !changes.is_empty() {
        if let Err(error) = apply_changes(engine, &spec.dir, &changes) {
            if !reserved {
                let _ = fs::remove_dir_all(&spec.dir);
            }
            return Err(error);
        }
    }
    let mut report = Report::default();
    report.result(format!("created {}", spec.dir.display()));
    match console {
        Some(nvram::Console::Set) => report.detail("the PROM console is the serial line"),
        Some(nvram::Console::Deferred) => report.detail(
            "the PROM console becomes the serial line when the PROM first initialises the NVRAM",
        ),
        _ => {}
    }
    if nodes_added {
        report.detail(format!(
            "{pipe_count} graphics pipes need {} nodes, so the machine has {} nodes",
            offer.nodes, offer.nodes
        ));
    }
    if offer.cpus_per_node != preset_offer.cpus_per_node {
        report.detail(format!(
            "{} holds {} CPUs, so each node has {}",
            offer.processor.id, offer.cpus_per_node[0], offer.cpus_per_node[0]
        ));
    }
    Ok(report)
}

/// Make the serial line the PROM console of the new machine in `dir`,
/// recording it for the first boot where the NVRAM is still blank.
fn prefer_serial_console(dir: &std::path::Path, build: &Build) -> Result<nvram::Console> {
    let mut file = read_machine(dir)?;
    let console = nvram::prefer_serial_console(dir, build, &mut file)?;
    if console == nvram::Console::Deferred {
        write_machine(dir, &file)?;
    }
    Ok(console)
}
