//! Creating a machine from a [`MachineSpec`].

use crate::change::apply_changes;
use crate::spec::MachineSpec;
use crate::{Change, Report};
use origami_engine::{Engine, EngineStores};
use origami_machine::{
    graphics, nvram, preset, profiles, read_machine, validate_create_inputs, write_machine, Build,
    Identity, MachineCreateOptions, MachineInit, Result,
};
use std::fs;

/// Create the machine `spec` describes. Validates the whole request before
/// it downloads firmware or writes anything, and leaves no directory behind
/// when it fails.
pub fn create(engine: &dyn Engine, spec: &MachineSpec) -> Result<Report> {
    let machines = engine.describe()?;
    let preset_offer = preset(&machines, &spec.preset)?;
    create_from(engine, &machines, spec, &preset_offer)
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

fn create_from_inner(
    engine: &dyn Engine,
    machines: &origami_machine::Description,
    spec: &MachineSpec,
    preset_offer: &Build,
    reserved: bool,
) -> Result<Report> {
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
    let pipe_count = pipes.len();
    let inputs = origami_machine::settings::resolve(
        machines,
        &offer,
        profiles::preset_inputs(&machines.engine, &spec.preset, spec.settings.clone()),
    )?;
    if reserved {
        origami_machine::validate_create_settings(
            &offer,
            spec.memory_per_node_mib,
            spec.identity.mac.as_deref(),
        )?;
    } else {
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
