//! Firmware-assisted upgrade through the control-plane API.
#![cfg(feature = "fake")]

mod common;

use common::Lab;

#[test]
fn chosen_firmware_upgrade_preserves_the_old_machine_file() {
    let lab = Lab::new(None);
    let machine = lab.root.path().join("old");
    std::fs::create_dir(&machine).unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/machines/format4-origin200.toml");
    let before = std::fs::read(fixture).unwrap();
    std::fs::write(machine.join("machine.toml"), &before).unwrap();
    let prom = lab.root.path().join("chosen-prom.bin");
    let io_prom = lab.root.path().join("chosen-io-prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    std::fs::write(&io_prom, [0u8; 16]).unwrap();
    let report = lab
        .core
        .upgrade_machine_with(
            "old".into(),
            Some(prom.to_string_lossy().into_owned()),
            Some(io_prom.to_string_lossy().into_owned()),
        )
        .unwrap();
    assert!(report.iter().any(|line| line.text.starts_with("upgraded ")));
    assert_eq!(
        std::fs::read(machine.join("machine.toml.format4")).unwrap(),
        before
    );
    assert!(lab.core.open_machine("old".into()).is_ok());
}
