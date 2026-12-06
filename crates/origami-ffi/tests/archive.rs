#![cfg(all(feature = "fake", any(target_os = "linux", target_os = "android")))]

use origami_ffi::{OrigamiCore, OrigamiCreateRequest, OrigamiOperationState};
use std::os::unix::fs::DirBuilderExt;

#[test]
fn snapshot_round_trip_through_control_plane() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let staging = root.path().join("staging");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&staging)
        .unwrap();
    let core = OrigamiCore::new(source.to_str().unwrap().into(), None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let create = core
        .create_machine(OrigamiCreateRequest {
            name: "Indy".into(),
            offering: "fake.1".into(),
            memory_per_node_mib: None,
            graphics: None,
            boot_prom: Some(prom.to_str().unwrap().into()),
            io_prom: None,
            engine: None,
            system_disk: None,
            identity: None,
        })
        .unwrap();
    assert_eq!(create.wait(None), OrigamiOperationState::Succeeded);
    let machine = core.open_machine(create.result_machine().unwrap()).unwrap();
    let snapshot = staging.join("machine");
    let export = machine
        .export_snapshot(snapshot.to_str().unwrap().into())
        .unwrap();
    assert_eq!(export.wait(None), OrigamiOperationState::Succeeded);
    let destination = root.path().join("destination");
    let core = OrigamiCore::new(destination.to_str().unwrap().into(), None).unwrap();
    let import = core
        .import_snapshot(snapshot.to_str().unwrap().into(), "restored".into())
        .unwrap();
    assert_eq!(import.wait(None), OrigamiOperationState::Succeeded);
    assert!(core.open_machine(import.result_machine().unwrap()).is_ok());
}
