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
        self.fake.info()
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
fn qemu_overlay_survives_core_archive_round_trip() {
    use std::os::unix::fs::DirBuilderExt;
    let tool = PathBuf::from(std::env::var_os("ORIGAMI_TEST_QEMU_IMG").unwrap());
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("stage");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .unwrap();
    let make_engine = || {
        Arc::new(TestEngine {
            fake: FakeEngine::new(),
            qemu: QemuEngine::new(Runtime::with_executables(
                &tool,
                &tool,
                &tool,
                root.path(),
                None,
            )),
        })
    };
    let source_core = Core::new(
        Config::new(root.path().join("source")),
        vec![make_engine()],
        None,
    )
    .unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0; 16]).unwrap();
    let create = source_core
        .create_machine(CreateRequest {
            name: "Indy".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(None), OperationState::Succeeded);
    let machine = source_core
        .open_machine(&create.result_machine().unwrap())
        .unwrap();
    let source = Path::new(machine.key());
    let drives = source.join("drives");
    std::fs::create_dir_all(&drives).unwrap();
    let base = drives.join("disk.chd");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../origami-qemu/tests/fixtures/synthetic.chd");
    let base_bytes = std::fs::read(fixture).unwrap();
    std::fs::write(&base, &base_bytes).unwrap();
    let mut digest = origami_machine::protected_media::ImportDigest::new();
    digest.update(&base_bytes);
    digest
        .finish(source, &base, &std::fs::File::open(&base).unwrap())
        .unwrap();
    let mut file = origami_machine::read_machine(source).unwrap();
    file.drive.push(origami_machine::Drive {
        name: "Disk".into(),
        kind: "disk".into(),
        bus: 0,
        target: 1,
        image: "drives/disk.chd".into(),
        read_only: false,
        overlay: true,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    });
    origami_machine::write_machine(source, &file).unwrap();
    let folder = source
        .join("state/overlays")
        .join(origami_machine::sha256_hex(b"0:1"));
    std::fs::create_dir_all(&folder).unwrap();
    let overlay = folder.join("disk.qcow2");
    let command = |args: &[&std::ffi::OsStr]| {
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
    command(&[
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
    let mut data = vec![0u8; 8 * 1024 * 1024];
    data[..10].copy_from_slice(b"guest-data");
    std::fs::write(&raw, data).unwrap();
    command(&[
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
    let snapshot = stage.join("Indy");
    assert_eq!(
        machine.export_snapshot(&snapshot).unwrap().wait(None),
        OperationState::Succeeded
    );
    let target_core = Core::new(
        Config::new(root.path().join("target")),
        vec![make_engine()],
        None,
    )
    .unwrap();
    let import = target_core.import_snapshot(&snapshot, "Restored").unwrap();
    assert_eq!(import.wait(None), OperationState::Succeeded);
    let restored = PathBuf::from(import.result_machine().unwrap());
    let disk = restored
        .join("state/overlays")
        .join(origami_machine::sha256_hex(b"0:1"))
        .join("disk.qcow2");
    command(&[
        "compare".as_ref(),
        "-f".as_ref(),
        "qcow2".as_ref(),
        "-F".as_ref(),
        "raw".as_ref(),
        disk.as_os_str(),
        raw.as_os_str(),
    ]);
    assert_eq!(
        std::fs::read(restored.join("drives/disk.chd")).unwrap(),
        base_bytes
    );
    assert!(
        origami_machine::protected_media::BaseIdentity::read_managed(
            &restored,
            &restored.join("drives/disk.chd")
        )
        .unwrap()
        .is_some()
    );
}
