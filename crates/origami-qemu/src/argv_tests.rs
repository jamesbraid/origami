//! The command line of every configuration in the fixture, recorded.
//! `ORIGAMI_UPDATE_SNAPSHOT=1` rewrites the record.

use crate::init::init_arguments;
use crate::runtime::{self, Display};
use crate::test_machines;
use origami_machine::graphics::{self, Request};
use origami_machine::{mac, model, profiles, Build, Description, Drive, Identity};
use std::fmt::Write;
use std::path::Path;

const RECORD: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/argv.txt");

fn drive(bus: u32, target: u32) -> Drive {
    Drive {
        name: format!("disk{bus}"),
        kind: "disk".into(),
        bus,
        target,
        image: format!("drives/disk{bus}.raw"),
        read_only: false,
        overlay: false,
        vendor: Some("SGI".into()),
        product: None,
        serial: Some("S1".into()),
        vendor_specific: None,
    }
}

/// Two launches of `build`: as created, and with a disk on every bus, the
/// last console line and one VNC server.
fn launches(machines: &Description, build: &Build) -> String {
    // The O2's board inputs come from its preset.
    let preset = if build.product.starts_with("o2") {
        "o2"
    } else {
        ""
    };
    let request = Request::default();
    let pipes = graphics::select(machines, &build.topology, build.nodes, &request).unwrap();
    let mut machine = model::Machine::from_build(
        build,
        None,
        Some(Identity::new(&mac::from_emu_id(build, 2).unwrap(), Some(2))),
        pipes,
        profiles::preset_inputs("qemu", preset, Default::default()),
    );
    let dir = Path::new("/m");
    let mut out = format!("{}\n", build.id);
    let mut write = |name: &str, args: &[String]| {
        // Windows joins paths with a backslash.
        writeln!(out, "  {name}: {}", args.join(" ").replace('\\', "/")).unwrap();
    };
    let init: Vec<String> = init_arguments(build, Path::new("/p"), None, Path::new("/m/state"))
        .unwrap()
        .into_iter()
        .map(|arg| arg.into_string().unwrap())
        .collect();
    write("init", &init);
    let plain = runtime::arguments(machines, dir, &machine.to_file(), build, Display::None);
    write("plain", &plain.unwrap());
    machine.drives = build
        .scsi_buses
        .iter()
        .enumerate()
        .map(|(bus, adapter)| drive(bus as u32, adapter.targets[0]))
        .collect();
    machine.console = origami_machine::serial::console_choices(build)
        .pop()
        .map(|port| port.name);
    machine.engine.set_host_gpu(true);
    let file = machine.to_file();
    let full = runtime::arguments(machines, dir, &file, build, Display::Vnc { port: 5901 });
    write("full", &full.unwrap());
    out
}

#[test]
fn every_configuration_keeps_its_command_line() {
    let machines = test_machines();
    let mut all: Vec<String> = machines
        .configurations()
        .iter()
        .map(|build| launches(&machines, build))
        .collect();
    assert_eq!(all.len(), 53);
    all.sort();
    let text = all.concat();
    if std::env::var_os("ORIGAMI_UPDATE_SNAPSHOT").is_some() {
        std::fs::write(RECORD, &text).unwrap();
    }
    let recorded = std::fs::read_to_string(RECORD).unwrap();
    for (now, then) in text.lines().zip(recorded.lines()) {
        assert_eq!(now, then);
    }
    assert_eq!(text.lines().count(), recorded.lines().count());
}
