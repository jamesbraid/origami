use super::{Config, Core, CreateRequest, OperationState};
use origami_engine::fake::FakeEngine;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn machine_name_problem_checks_syntax_and_existing_entries() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        Config::new(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    assert_eq!(core.machine_name_problem("new Indy"), None);
    assert!(core.machine_name_problem("../outside").is_some());

    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let operation = core
        .create_machine(CreateRequest {
            name: "used".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        operation.wait(Some(Duration::from_secs(10))),
        OperationState::Succeeded
    );
    assert!(core.machine_name_problem("used").is_some());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn android_atomic_create_can_publish_a_firmware_only_machine() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        private_config(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();

    let operation = core
        .create_machine(CreateRequest {
            name: "console-only".into(),
            offering: "fake.1".into(),
            engine: Some("fake".into()),
            boot_prom: Some(prom),
            system_disk: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        operation.wait(Some(Duration::from_secs(10))),
        OperationState::Succeeded
    );

    let key = operation.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    assert!(machine.settings().unwrap().drives.is_empty());
    assert!(std::path::Path::new(&key).join("state").is_dir());
    assert_eq!(
        std::fs::read_dir(root.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(".origami-create-"))
            .count(),
        0,
    );
}

#[test]
fn desktop_create_accepts_an_in_place_raw_image_without_a_recognized_extension() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        Config::new(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    let image = root.path().join("disk.bin");
    std::fs::write(&image, [0u8; 512]).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let operation = core
        .create_machine(CreateRequest {
            name: "desktop-raw".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            system_disk: Some(super::SystemDisk::Image {
                file: image.clone(),
                copy: false,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        operation.wait(Some(Duration::from_secs(10))),
        OperationState::Succeeded
    );
    let machine = core
        .open_machine(&operation.result_machine().unwrap())
        .unwrap();
    let disk = &machine.settings().unwrap().drives[0].image;
    assert_eq!(
        std::fs::canonicalize(disk).unwrap(),
        std::fs::canonicalize(image).unwrap()
    );
}

fn private_config(root: &std::path::Path) -> Config {
    let mut config = Config::new(root);
    config.profile.media_copied_in = true;
    config.profile.publish_after_copy = true;
    config
}
