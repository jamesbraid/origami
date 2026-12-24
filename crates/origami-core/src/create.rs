//! Creating a machine from a [`MachineSpec`].

use crate::change::apply_changes;
use crate::spec::{MachineSpec, ProductRequest};
use crate::{Change, Report};
use origami_engine::{Engine, EngineStores};
use origami_machine::describe::{Firmware, Request};
use origami_machine::vocabulary;
use origami_machine::{
    graphics, listing, nvram, preset, profiles, read_machine, validate_create_inputs,
    write_machine, Build, Description, Identity, MachineCreateOptions, MachineInit, Result,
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
    check_product(&known, &request.product)?;
    let spec = MachineSpec {
        preset: String::new(),
        ..spec.clone()
    };
    let mut refusals = vec![];
    for (engine, machines) in &described {
        let id = engine.info().id;
        let resolved = machines.as_ref().map_err(ToString::to_string);
        let resolved = resolved.and_then(|machines| {
            configuration(machines, &spec, request)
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

/// Refuse a product that no engine builds, naming those that one does.
fn check_product(known: &[&Arc<Description>], product: &str) -> Result<()> {
    if known
        .iter()
        .any(|machines| machines.machine(product).is_some())
    {
        return Ok(());
    }
    let machines = known.iter().flat_map(|machines| &machines.machines);
    let mut products: Vec<_> = machines.map(|machine| &*machine.name).collect();
    products.sort_unstable();
    products.dedup();
    let with_needs = |product: &str| {
        let ways = known.iter().filter(|m| m.machine(product).is_some());
        let mut ways = ways.map(|machines| needs(machines, product));
        let first = ways.next().unwrap_or_default();
        // Another engine may build it with nothing given.
        match first.is_empty() || ways.any(|needs| needs.is_empty()) {
            true => product.to_owned(),
            false => format!("{product} ({first})"),
        }
    };
    let products: Vec<_> = products.into_iter().map(with_needs).collect();
    let products = products.join(", ");
    let error = format!("no engine here builds the product {product}; choose {products}");
    let error = known.iter().fold(error, |error, machines| {
        machines.with_absent_programs(error)
    });
    Err(error.into())
}

/// The images among `firmware` that a machine needs and nobody can download.
pub(crate) fn undownloadable(firmware: &[Firmware]) -> Vec<&Firmware> {
    let proms = origami_machine::assets::manifest();
    let supplied = |kind: &str| proms.as_ref().is_ok_and(|proms| proms.get(kind).is_ok());
    let missing = firmware.iter().filter(|f| f.required && !supplied(&f.kind));
    missing.collect()
}

/// What `create` must be given to make a plain `product`; empty for nothing.
fn needs(machines: &Description, product: &str) -> String {
    let request = ProductRequest {
        product: product.into(),
        ..Default::default()
    };
    let Ok(usual) = configuration(machines, &MachineSpec::new("", ""), &request) else {
        return String::new();
    };
    let mut needs: Vec<_> = undownloadable(&usual.firmware)
        .into_iter()
        .map(|image| match &*image.name {
            "io-prom" => "--io-prom".to_owned(),
            _ => "--prom".to_owned(),
        })
        .collect();
    let settings = usual.settings.iter();
    let given = settings.filter(|s| s.required && s.default.is_none());
    needs.extend(given.map(|setting| {
        let slot = setting.slots.as_ref().and_then(|slots| slots.keys.first());
        let slot = slot.map(|slot| format!(".{slot}")).unwrap_or_default();
        format!("--set {}{slot}", setting.name)
    }));
    match needs.is_empty() {
        true => String::new(),
        false => format!("needs {}", needs.join(" and ")),
    }
}

fn configuration(
    machines: &Description,
    spec: &MachineSpec,
    request: &ProductRequest,
) -> Result<Build> {
    let nodes = request.nodes.filter(|_| request.processors.is_none());
    let request = Request {
        product: request.product.clone(),
        population: request.processors.clone().unwrap_or_default(),
        processor: spec.processor.clone(),
        modules: request.modules.clone(),
        cables: request.cables.clone(),
    };
    let build = machines
        .find(&request)
        .map_err(origami_machine::describe::join)?;
    match nodes {
        Some(nodes) => profiles::with_nodes(machines, &build, nodes),
        None => Ok(build),
    }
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
    let most = |build: &Build| build.graphics.as_ref().map_or(0, |g| g.max_pipes);
    let mut for_pipes = None;
    if let Some(pipes) = spec.graphics.pipes.filter(|pipes| *pipes > most(&offer)) {
        let standard = |b: &&Build| b.product == offer.product && !b.listed;
        let sizes = machines
            .builds
            .iter()
            .filter(standard)
            .filter(|_| !offer.listed);
        let fits = sizes.clone().filter(|build| most(build) >= pipes);
        for_pipes = fits.map(|build| build.nodes).min();
        let most = sizes.map(most).max().filter(|most| *most > 0);
        if let (None, Some(most)) = (for_pipes, most) {
            let product = &offer.product;
            return Err(format!("{product} takes at most {most} graphics pipe(s)").into());
        }
    }
    let wanted = for_pipes.into_iter().chain(spec.nodes).max();
    let (offer, nodes_added) = match wanted {
        Some(nodes) if nodes > offer.nodes => (
            profiles::with_nodes(machines, &offer, nodes)?,
            for_pipes.is_some(),
        ),
        _ => (offer, false),
    };
    let pipes = graphics::select(&offer, &request)?;
    let inputs = origami_machine::settings::resolve(machines, &offer, spec.settings.clone())?;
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
    let headless = pipe_count == 0 && offer.graphics.is_some();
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
    if pipe_count == 0 && !vocabulary::get().onboard_display(&offer.product) {
        report.detail("it has no graphics");
    }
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
