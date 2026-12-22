#![cfg(all(unix, feature = "fake", feature = "qemu"))]

use origami_core::facade::{Config, Core, CreateRequest, OperationState};
use origami_engine::fake::FakeEngine;
use origami_engine::{Catalogue, Engine, EngineInfo, LaunchPlan, Report, Session, Wake, Wiring};
use origami_machine::{dir::MachineDir, model::Machine, stores::FirmwareSet, Offering};
use origami_qemu::{QemuEngine, Runtime};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct TestEngine {
    fake: FakeEngine,
    qemu: QemuEngine,
}

impl Engine for TestEngine {
    fn info(&self) -> EngineInfo {
        let mut info = self.fake.info();
        info.capabilities
            .disk_formats
            .iter_mut()
            .find(|f| f.kind == origami_engine::DriveKind::Disk)
            .unwrap()
            .formats
            .push(origami_engine::DiskFormat::Chd);
        info
    }
    fn catalogue(&self) -> origami_engine::Result<Arc<Catalogue>> {
        self.fake.catalogue()
    }
    fn firmware(
        &self,
        offering: &Offering,
        boot: Option<&Path>,
        io: Option<&Path>,
    ) -> origami_engine::Result<FirmwareSet> {
        self.fake.firmware(offering, boot, io)
    }
    fn validate(&self, machine: &Machine, dir: &MachineDir) -> Report {
        self.fake.validate(machine, dir)
    }
    fn prepare_stores(
        &self,
        offering: &Offering,
        proms: &FirmwareSet,
        state: &Path,
    ) -> origami_engine::Result<()> {
        self.fake.prepare_stores(offering, proms, state)
    }
    fn create_disk(&self, stem: &Path, size_mib: u64) -> origami_engine::Result<PathBuf> {
        self.fake.create_disk(stem, size_mib)
    }
    fn rebind_imported_overlay(
        &self,
        overlay: &Path,
        old: &Path,
        base: &Path,
    ) -> origami_engine::Result<()> {
        self.qemu.rebind_imported_overlay(overlay, old, base)
    }
    fn plan(
        &self,
        machine: &Machine,
        dir: &MachineDir,
        wiring: &Wiring,
    ) -> origami_engine::Result<LaunchPlan> {
        self.fake.plan(machine, dir, wiring)
    }
    fn launch(&self, plan: LaunchPlan, wake: Wake) -> origami_engine::Result<Arc<dyn Session>> {
        self.fake.launch(plan, wake)
    }
}

#[test]
#[ignore = "requires a QEMU image tool"]
fn qemu_overlay_survives_missing_chd_repair() {
    let tool = PathBuf::from(std::env::var_os("ORIGAMI_TEST_QEMU_IMG").unwrap());
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(TestEngine {
        fake: FakeEngine::new(),
        qemu: QemuEngine::new(Runtime::with_executables(
            &tool,
            &tool,
            &tool,
            root.path(),
            None,
        )),
    });
    let core = Core::new(Config::new(root.path().join("library")), vec![engine], None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0; 16]).unwrap();
    let create = core
        .create_machine(CreateRequest {
            name: "Indy".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(None), OperationState::Succeeded);
    let machine = core
        .open_machine(&create.result_machine().unwrap())
        .unwrap();
    let dir = Path::new(machine.key());
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../origami-qemu/tests/fixtures/synthetic.chd");
    let base = root.path().join("external.chd");
    let selected = root.path().join("selected");
    std::fs::copy(&fixture, &base).unwrap();
    std::fs::copy(&fixture, &selected).unwrap();
    let mut file = origami_machine::read_machine(dir).unwrap();
    file.drive.push(origami_machine::Drive {
        name: "Disk".into(),
        kind: "disk".into(),
        bus: 0,
        target: 1,
        image: base.display().to_string(),
        read_only: false,
        overlay: true,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    });
    origami_machine::write_machine(dir, &file).unwrap();
    let folder = dir
        .join("state/overlays")
        .join(origami_machine::sha256_hex(b"0:1"));
    std::fs::create_dir_all(&folder).unwrap();
    let overlay = folder.join("disk.qcow2");
    let run = |args: &[&std::ffi::OsStr]| {
        let output = std::process::Command::new(&tool)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&[
        "create".as_ref(),
        "-f".as_ref(),
        "qcow2".as_ref(),
        "-F".as_ref(),
        "chd".as_ref(),
        "-b".as_ref(),
        base.as_os_str(),
        overlay.as_os_str(),
    ]);
    let raw = root.path().join("expected.raw");
    let mut bytes = vec![0u8; 8 * 1024 * 1024];
    bytes[..10].copy_from_slice(b"guest-data");
    std::fs::write(&raw, bytes).unwrap();
    run(&[
        "convert".as_ref(),
        "-n".as_ref(),
        "-S".as_ref(),
        "0".as_ref(),
        "-f".as_ref(),
        "raw".as_ref(),
        "-O".as_ref(),
        "qcow2".as_ref(),
        raw.as_os_str(),
        overlay.as_os_str(),
    ]);
    let identity = origami_machine::protected_media::BaseIdentity::read(&base).unwrap();
    std::fs::write(
        folder.join("base.json"),
        serde_json::to_vec(&identity).unwrap(),
    )
    .unwrap();
    std::fs::remove_file(&base).unwrap();
    let before = std::fs::read(&overlay).unwrap();
    let mut different = std::fs::read(&selected).unwrap();
    let last = different.len() - 1;
    different[last] ^= 1;
    let wrong = root.path().join("wrong.chd");
    std::fs::write(&wrong, different).unwrap();
    assert!(matches!(
        machine
            .repair_missing_disk(&wrong, "Disk")
            .unwrap()
            .wait(None),
        OperationState::Failed(_)
    ));
    assert_eq!(std::fs::read(&overlay).unwrap(), before);
    assert_eq!(
        machine
            .repair_missing_disk(&selected, "Disk")
            .unwrap()
            .wait(None),
        OperationState::Succeeded
    );
    std::fs::remove_file(&selected).unwrap();
    run(&[
        "compare".as_ref(),
        "-f".as_ref(),
        "qcow2".as_ref(),
        "-F".as_ref(),
        "raw".as_ref(),
        overlay.as_os_str(),
        raw.as_os_str(),
    ]);
    let repaired = origami_machine::read_machine(dir).unwrap();
    assert_eq!(
        std::fs::read(origami_machine::resolve(dir, &repaired.drive[0].image)).unwrap(),
        std::fs::read(fixture).unwrap()
    );
}
