//! Launch arguments for the presets, which need the description's engine data.

use crate::runtime;
use crate::test_machines;
use origami_machine::{model, preset, Build, MachineFile};
use std::path::Path;

fn file(build: &Build) -> MachineFile {
    model::Machine::from_build(build, None, None, vec![], Default::default()).to_file()
}

/// The argument that follows `name`.
fn option(args: &[String], name: &str) -> Option<String> {
    let mut pairs = args.windows(2);
    pairs.find(|p| p[0] == name).map(|p| p[1].clone())
}

#[test]
fn a_standard_machine_is_asked_for_by_its_size() {
    let machines = test_machines();
    for (id, machine) in [
        (
            "octane.1",
            "octane,processor=r10000-195mhz-1mb,nodes=1,population=1,",
        ),
        (
            "onyx2-rack.2-1",
            "onyx2-rack,processor=r10000-180mhz-1mb,nodes=2,population=2:1,",
        ),
    ] {
        let build = &crate::test_build(&machines, id);
        let display = runtime::Display::Vnc { port: 5901 };
        let dir = Path::new("/machine");
        let args = runtime::arguments(&machines, dir, &file(build), build, display).unwrap();
        let given = option(&args, "-M").unwrap();
        assert!(given.starts_with(machine), "{given}");
        assert_eq!(option(&args, "-smp").unwrap(), build.cpus.to_string());
        // The processor module brings the CPU.
        assert_eq!(option(&args, "-cpu"), None);
    }
}

#[test]
fn a_listed_machine_is_asked_for_module_by_module() {
    let machines = test_machines();
    let build = machines.builds.iter();
    let mut build = build.filter(|b| b.listed && b.product == "origin3400");
    let mut build = build.next().unwrap().clone();
    build.cabled = true;
    let build = &build;
    let dir = Path::new("/machine");
    let display = runtime::Display::None;
    let args = runtime::arguments(&machines, dir, &file(build), build, display).unwrap();
    let given = option(&args, "-M").unwrap();
    for part in [
        "origin3400,processor=r12000-400mhz-8mb,modules.0.type=c-brick,modules.0.at=001c10,",
        ",modules.0.nodes.0=4,modules.1.type=i-brick,modules.1.at=001i14,",
        ",modules.3.at=001c04,modules.3.nodes.0=2,",
        ",cables.0.ends.0=001c10/link,cables.0.ends.1=001r19/2,",
        // QEMU numbers the flash through the machine; the file is the C-brick's.
        ",node1-flash=node1-flash",
    ] {
        assert!(given.contains(part), "{part} in {given}");
    }
    assert_eq!(option(&args, "-smp").unwrap(), "6");
    let flash = "node-name=node1-flash,file.driver=file,\
                 file.filename=/machine/state/001c04-node0-flash.raw";
    let mut paths = args.iter().map(|arg| arg.replace('\\', "/"));
    assert!(paths.any(|arg| arg.contains(flash)), "{args:?}");
}

#[test]
fn settings_go_to_their_target() {
    let machines = test_machines();
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("mac.bin");
    std::fs::write(&record, [0u8; 512]).unwrap();
    let record = record.display().to_string();
    let o = &preset(&machines, "fuel-1").unwrap();
    let mut f = file(o);
    let option = |args: &[String], name: &str| option(args, name).unwrap_or_default();
    let args = runtime::arguments(
        &machines,
        Path::new("/machine"),
        &f,
        o,
        runtime::Display::None,
    )
    .unwrap();
    assert!(!option(&args, "-M").contains("board-id-word"));
    assert_eq!(option(&args, "-cpu"), "");
    f.machine.inputs = [
        ("board-id-word", "0x4000"),
        ("l1-revision", "1.2.3"),
        ("prid", "0xf14"),
        ("fuel-mac-eeprom", record.as_str()),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let args = runtime::arguments(
        &machines,
        Path::new("/machine"),
        &f,
        o,
        runtime::Display::None,
    )
    .unwrap();
    let machine = option(&args, "-M");
    assert!(machine.contains(",board-id-word=0x4000"), "{machine}");
    assert!(machine.contains(",l1-revision=1.2.3"), "{machine}");
    assert!(
        machine.contains(&format!(",fuel-mac-eeprom={record}")),
        "{machine}"
    );
    assert!(!machine.contains("prid"), "{machine}");
    assert_eq!(
        option(&args, "-cpu"),
        format!("{},r14000-prid=0xf14", o.processor.part)
    );

    // Octane takes its flash straps and processor words the same way.
    let octane = &preset(&machines, "octane-impact").unwrap();
    let mut f = file(octane);
    f.machine.inputs = [("flash-select", "on"), ("prid", "0xe24")]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    let args = runtime::arguments(
        &machines,
        Path::new("/machine"),
        &f,
        octane,
        runtime::Display::None,
    )
    .unwrap();
    assert!(option(&args, "-M").contains(",flash-select=on"));
    assert_eq!(option(&args, "-cpu"), "R10000,r10000-prid=0xe24");
    assert!(preset(&machines, "origin350-2").is_err());
    assert!(preset(&machines, "tezro-4").is_err());
}
