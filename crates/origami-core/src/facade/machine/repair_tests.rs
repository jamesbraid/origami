use super::*;
use crate::facade::{Config, Core, CreateRequest, OperationState};
use origami_engine::fake::FakeEngine;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn a_missing_disk_is_repaired_from_a_private_copy_without_reordering_drives() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        Config::new(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let op = core
        .create_machine(CreateRequest {
            name: "repair".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    let wait = Some(Duration::from_secs(60));
    assert_eq!(op.wait(wait), OperationState::Succeeded);
    let key = op.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let old = root.path().join("old.raw");
    let source = root.path().join("new.raw");
    std::fs::write(&old, [1u8; 2048]).unwrap();
    std::fs::write(&source, [2u8; 2048]).unwrap();
    machine
        .apply_change(&Change::AttachDrive(crate::DriveRequest {
            file: old.clone(),
            kind: crate::DriveKind::Disk,
            bus: 0,
            target: 1,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }))
        .unwrap();
    let before = origami_machine::read_machine(Path::new(&key))
        .unwrap()
        .drive;
    std::fs::remove_file(old).unwrap();
    assert_eq!(
        machine.missing_disk_for_repair().unwrap().as_deref(),
        Some("disk1")
    );
    assert_eq!(
        machine
            .repair_missing_disk(&source, "disk1")
            .unwrap()
            .wait(wait),
        OperationState::Succeeded
    );
    std::fs::remove_file(&source).unwrap();
    let after = origami_machine::read_machine(Path::new(&key))
        .unwrap()
        .drive;
    assert_eq!(after.len(), before.len());
    let mut expected = before[0].clone();
    expected.image = after[0].image.clone();
    assert_eq!(after[0], expected);
    assert_eq!(
        std::fs::read(origami_machine::resolve(Path::new(&key), &after[0].image)).unwrap(),
        [2u8; 2048]
    );
    assert_eq!(machine.missing_disk_for_repair().unwrap(), None);
}

#[test]
fn repairs_two_missing_disks_one_at_a_time() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        Config::new(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let wait = Some(Duration::from_secs(60));
    let create = core
        .create_machine(CreateRequest {
            name: "two-missing".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(wait), OperationState::Succeeded);
    let key = create.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let first = root.path().join("first.raw");
    let second = root.path().join("second.raw");
    let replacement = root.path().join("selected");
    for path in [&first, &second, &replacement] {
        std::fs::write(path, [1u8; 2048]).unwrap();
    }
    for (path, target) in [(&first, 1), (&second, 2)] {
        machine
            .apply_change(&Change::AttachDrive(crate::DriveRequest {
                file: path.clone(),
                kind: crate::DriveKind::Disk,
                bus: 0,
                target,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            }))
            .unwrap();
    }
    std::fs::remove_file(first).unwrap();
    std::fs::remove_file(second).unwrap();
    assert_eq!(
        machine
            .repair_missing_disk(&replacement, "disk1")
            .unwrap()
            .wait(wait),
        OperationState::Succeeded
    );
    assert_eq!(
        machine.missing_disk_for_repair().unwrap().as_deref(),
        Some("disk2")
    );
    assert_eq!(
        machine
            .repair_missing_disk(&replacement, "disk2")
            .unwrap()
            .wait(wait),
        OperationState::Succeeded
    );
    assert_eq!(machine.missing_disk_for_repair().unwrap(), None);
}

#[test]
fn cancellation_before_publication_preserves_the_missing_disk_setting() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        Config::new(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let wait = Some(Duration::from_secs(60));
    let create = core
        .create_machine(CreateRequest {
            name: "cancel-repair".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(wait), OperationState::Succeeded);
    let key = create.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let old = root.path().join("old.raw");
    let source = root.path().join("large.raw");
    std::fs::write(&old, [1u8; 2048]).unwrap();
    std::fs::File::create(&source)
        .unwrap()
        .set_len(128 * 1024 * 1024)
        .unwrap();
    machine
        .apply_change(&Change::AttachDrive(crate::DriveRequest {
            file: old.clone(),
            kind: crate::DriveKind::Disk,
            bus: 0,
            target: 1,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }))
        .unwrap();
    let before = std::fs::read(Path::new(&key).join("machine.toml")).unwrap();
    std::fs::remove_file(old).unwrap();
    let operation = machine.repair_missing_disk(&source, "disk1").unwrap();
    assert!(operation.cancel());
    assert_eq!(operation.wait(wait), OperationState::Cancelled);
    assert_eq!(
        std::fs::read(Path::new(&key).join("machine.toml")).unwrap(),
        before
    );
    assert!(source.exists());
}

struct ChdFake(FakeEngine);
impl Engine for ChdFake {
    fn info(&self) -> origami_engine::EngineInfo {
        let mut info = self.0.info();
        info.capabilities
            .disk_formats
            .iter_mut()
            .find(|f| f.kind == origami_engine::DriveKind::Disk)
            .unwrap()
            .formats
            .push(origami_engine::DiskFormat::Chd);
        info
    }
    fn catalogue(&self) -> origami_engine::Result<Arc<origami_engine::Catalogue>> {
        self.0.catalogue()
    }
    fn firmware(
        &self,
        offering: &origami_machine::Offering,
        boot: Option<&Path>,
        io: Option<&Path>,
    ) -> origami_engine::Result<origami_machine::stores::FirmwareSet> {
        self.0.firmware(offering, boot, io)
    }
    fn validate(
        &self,
        machine: &origami_machine::model::Machine,
        dir: &origami_machine::dir::MachineDir,
    ) -> origami_engine::Report {
        self.0.validate(machine, dir)
    }
    fn prepare_stores(
        &self,
        offering: &origami_machine::Offering,
        proms: &origami_machine::stores::FirmwareSet,
        state: &Path,
    ) -> origami_engine::Result<()> {
        self.0.prepare_stores(offering, proms, state)
    }
    fn create_disk(&self, stem: &Path, size: u64) -> origami_engine::Result<PathBuf> {
        self.0.create_disk(stem, size)
    }
    fn plan(
        &self,
        machine: &origami_machine::model::Machine,
        dir: &origami_machine::dir::MachineDir,
        wiring: &origami_engine::Wiring,
    ) -> origami_engine::Result<origami_engine::LaunchPlan> {
        self.0.plan(machine, dir, wiring)
    }
    fn launch(
        &self,
        plan: origami_engine::LaunchPlan,
        wake: origami_engine::Wake,
    ) -> origami_engine::Result<Arc<dyn Session>> {
        self.0.launch(plan, wake)
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn repairing_missing_chd_retains_iris_guest_writes_and_rejects_a_different_base() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(ChdFake(FakeEngine::new()));
    let core = Core::new(Config::new(root.path()), vec![engine], None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let wait = Some(Duration::from_secs(60));
    let create = core
        .create_machine(CreateRequest {
            name: "missing-chd".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(wait), OperationState::Succeeded);
    let key = create.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../origami-qemu/tests/fixtures/synthetic.chd");
    let old = root.path().join("old.chd");
    let selected = root.path().join("selected");
    std::fs::copy(&source, &old).unwrap();
    std::fs::copy(&source, &selected).unwrap();
    let dir = Path::new(&key);
    let mut file = origami_machine::read_machine(dir).unwrap();
    file.drive.push(origami_machine::Drive {
        name: "disk1".into(),
        kind: "disk".into(),
        bus: 0,
        target: 1,
        image: old.display().to_string(),
        read_only: false,
        overlay: true,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    });
    origami_machine::write_machine(dir, &file).unwrap();
    let overlay = dir
        .join("state/iris-overlays")
        .join(origami_machine::sha256_hex(b"0:1"));
    std::fs::create_dir_all(&overlay).unwrap();
    let identity = origami_machine::protected_media::BaseIdentity::read(&old).unwrap();
    std::fs::write(
        overlay.join("base.json"),
        serde_json::to_vec(&identity).unwrap(),
    )
    .unwrap();
    std::fs::write(overlay.join("diff.chd"), b"guest writes").unwrap();
    std::fs::write(overlay.join("ready"), b"1\n").unwrap();
    std::fs::write(overlay.join("diff.chd.lock"), b"").unwrap();
    std::fs::remove_file(old).unwrap();
    let mut wrong = std::fs::read(&selected).unwrap();
    let last = wrong.len() - 1;
    wrong[last] ^= 1;
    let different = root.path().join("different.chd");
    std::fs::write(&different, wrong).unwrap();
    assert!(matches!(
        machine
            .repair_missing_disk(&different, "disk1")
            .unwrap()
            .wait(wait),
        OperationState::Failed(_)
    ));
    assert_eq!(
        std::fs::read(overlay.join("diff.chd")).unwrap(),
        b"guest writes"
    );
    assert_eq!(
        machine
            .repair_missing_disk(&selected, "disk1")
            .unwrap()
            .wait(wait),
        OperationState::Succeeded
    );
    assert_eq!(
        std::fs::read(overlay.join("diff.chd")).unwrap(),
        b"guest writes"
    );
    let new = origami_machine::read_machine(dir).unwrap();
    let base = origami_machine::resolve(dir, &new.drive[0].image);
    let rebound: origami_machine::protected_media::BaseIdentity =
        serde_json::from_slice(&std::fs::read(overlay.join("base.json")).unwrap()).unwrap();
    assert!(rebound.matches(&base).unwrap());
    std::fs::remove_file(selected).unwrap();
    assert!(base.is_file());
}

#[test]
fn repairing_a_disk_with_saved_raw_writes_is_refused_and_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        Config::new(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let wait = Some(Duration::from_secs(60));
    let create = core
        .create_machine(CreateRequest {
            name: "missing-raw".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(wait), OperationState::Succeeded);
    let key = create.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let dir = Path::new(&key);
    let old = root.path().join("old.img");
    let selected = root.path().join("selected");
    std::fs::write(&selected, [7u8; 4096]).unwrap();
    let mut file = origami_machine::read_machine(dir).unwrap();
    file.drive.push(origami_machine::Drive {
        name: "disk1".into(),
        kind: "disk".into(),
        bus: 0,
        target: 1,
        image: old.display().to_string(),
        read_only: false,
        overlay: true,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    });
    origami_machine::write_machine(dir, &file).unwrap();
    let before = std::fs::read(dir.join("machine.toml")).unwrap();
    let listing = || {
        let mut names: Vec<_> = std::fs::read_dir(dir.join("drives"))
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let drives = listing();
    let writes = dir.join("state/disks/disk-1.img.overlay");
    std::fs::create_dir_all(writes.parent().unwrap()).unwrap();
    std::fs::write(&writes, b"raw writes").unwrap();

    let repair = || {
        machine
            .repair_missing_disk(&selected, "disk1")
            .unwrap()
            .wait(wait)
    };
    let OperationState::Failed(error) = repair() else {
        panic!("the repair was not refused");
    };
    let message = format!("{error:?}");
    assert!(message.contains("disk-1.img.overlay"), "{message}");
    assert!(message.contains("old.img"), "{message}");
    assert_eq!(std::fs::read(&writes).unwrap(), b"raw writes");
    assert_eq!(std::fs::read(dir.join("machine.toml")).unwrap(), before);
    assert_eq!(listing(), drives);

    // Only Linux can repair a disk that has an overlay.
    if cfg!(any(target_os = "linux", target_os = "android")) {
        std::fs::remove_file(writes).unwrap();
        assert_eq!(repair(), OperationState::Succeeded);
    }
}
