use super::super::android_machines::AndroidHostMemory;
use super::super::{
    AndroidError, Config, Core, CreateRequest, ErrorKind, HostProfile, OperationState,
};
#[cfg(any(target_os = "linux", target_os = "android"))]
use crate::Change;
use origami_engine::fake::FakeEngine;
use origami_engine::{
    Description, Engine, EngineInfo, LaunchPlan, Report, Result, Session, Wake, Wiring,
};
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine as MachineModel;
use origami_machine::stores::FirmwareSet;
use origami_machine::Build;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

// Creation fsyncs the disk copy, which can take seconds on a busy runner.
const WAIT: Duration = Duration::from_secs(60);

struct QemuTestEngine {
    fake: FakeEngine,
    machines: Arc<Description>,
    embedded_prom: tempfile::TempDir,
    engine_id: &'static str,
    plan_gate:
        std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

impl QemuTestEngine {
    fn new() -> Self {
        Self::with_engine("qemu", "octane2")
    }

    fn iris() -> Self {
        Self::with_engine("iris", "indy")
    }

    fn with_engine(engine_id: &'static str, product: &str) -> Self {
        let fake = FakeEngine::new();
        let embedded_prom = tempfile::tempdir().unwrap();
        let embedded_prom_file = embedded_prom.path().join("prom.bin");
        std::fs::write(&embedded_prom_file, [0u8; 16]).unwrap();
        let mut machines = (*fake.describe().unwrap()).clone();
        let base = machines.builds[0].clone();
        let machine = machines.machine("fake").unwrap().clone();
        let mut products = vec![product];
        if engine_id == "qemu" {
            products.push("o2");
        }
        machines.engine = engine_id.into();
        let named = |product: &&str| {
            let mut machine = machine.clone();
            machine.name = (*product).into();
            machine
        };
        machines.machines = products.iter().map(named).collect();
        let build = |product: &str| {
            let mut build = base.clone();
            build.product = product.into();
            build.id.product = product.into();
            build.memory.default = 64;
            build.memory.accepted = vec![64, 128];
            let fake_data = build.engine.remove("fake").unwrap();
            build.engine = [(engine_id.into(), fake_data)].into();
            build
        };
        machines.builds = products.into_iter().map(build).collect();
        Self {
            fake,
            machines: Arc::new(machines),
            embedded_prom,
            engine_id,
            plan_gate: std::sync::Mutex::new(None),
        }
    }

    fn as_fake_model(model: &MachineModel) -> MachineModel {
        let mut model = model.clone();
        model.engine.id = "fake".into();
        model.product = "fake".into();
        model
    }
}

impl Engine for QemuTestEngine {
    fn info(&self) -> EngineInfo {
        let mut info = self.fake.info();
        info.id = self.engine_id.into();
        info.capabilities.host_dns = self.engine_id == "iris";
        for drives in &mut info.capabilities.disk_formats {
            drives.formats.push(origami_engine::DiskFormat::Chd);
        }
        info
    }

    fn describe(&self) -> Result<Arc<Description>> {
        Ok(self.machines.clone())
    }

    fn firmware(
        &self,
        offering: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<FirmwareSet> {
        let embedded = self.embedded_prom.path().join("prom.bin");
        let boot_prom = if self.engine_id == "iris" {
            boot_prom
        } else {
            boot_prom.or(Some(embedded.as_path()))
        };
        self.fake.firmware(offering, boot_prom, io_prom)
    }

    fn validate(&self, model: &MachineModel, dir: &MachineDir) -> Report {
        self.fake.validate(&Self::as_fake_model(model), dir)
    }

    fn guest_writes(&self, dir: &MachineDir, drive: &origami_machine::Drive) -> Vec<PathBuf> {
        dir.guest_writes(&format!("{}-overlays", self.engine_id), &[], drive)
    }

    fn prepare_stores(&self, offering: &Build, proms: &FirmwareSet, state: &Path) -> Result<()> {
        self.fake.prepare_stores(offering, proms, state)
    }

    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
        self.fake.create_disk(stem, size_mib)
    }

    fn plan(&self, model: &MachineModel, dir: &MachineDir, wiring: &Wiring) -> Result<LaunchPlan> {
        let gate = self.plan_gate.lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
        self.fake.plan(&Self::as_fake_model(model), dir, wiring)
    }

    fn launch(&self, plan: LaunchPlan, wake: Wake) -> Result<Arc<dyn Session>> {
        self.fake.launch(plan, wake)
    }
}

fn android_config(root: &Path) -> Config {
    let mut config = Config::new(root);
    config.profile = HostProfile::android();
    config
}

fn host_memory() -> AndroidHostMemory {
    AndroidHostMemory {
        total_bytes: 800 * 1024 * 1024,
        available_bytes: 800 * 1024 * 1024,
        low_memory: false,
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn shared_qemu_machine(root: &Path) -> (Core, Core, String) {
    let first = Core::new(
        android_config(root),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    let second = Core::new(
        android_config(root),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    first.set_android_memory_info(host_memory());
    let prom = root.join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let created = first
        .create_machine(CreateRequest {
            name: "shared".into(),
            offering: "octane2.1".into(),
            engine: Some("qemu".into()),
            boot_prom: Some(prom),
            memory_per_node_mib: Some(64),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(created.wait(Some(WAIT)), OperationState::Succeeded);
    (first, second, created.result_machine().unwrap())
}

#[test]
fn core_create_rejects_an_unapproved_qemu_product() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());

    let result = core.create_machine(CreateRequest {
        name: "unsupported".into(),
        offering: "o2.1".into(),
        engine: Some("qemu".into()),
        memory_per_node_mib: Some(64),
        ..Default::default()
    });

    match result {
        Err(error) => assert_eq!(error.kind, ErrorKind::Unsupported),
        Ok(_) => panic!("Core created a QEMU product outside the Android allowlist"),
    }
    assert!(!root.path().join("unsupported").exists());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn android_atomic_qemu_disk_copy_can_resolve_firmware_without_a_local_prom() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    let disk = root.path().join("system.raw");
    std::fs::write(&disk, [0u8; 512]).unwrap();

    let operation = core
        .create_machine(CreateRequest {
            name: "qemu-no-local-prom".into(),
            offering: "octane2.1".into(),
            engine: Some("qemu".into()),
            system_disk: Some(super::super::SystemDisk::Image {
                file: disk,
                copy: true,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
    assert_eq!(
        core.open_machine(&operation.result_machine().unwrap())
            .unwrap()
            .settings()
            .unwrap()
            .drives
            .len(),
        1
    );
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn only_a_user_mode_machine_of_an_engine_that_asks_for_dns_needs_the_host_to_answer_it() {
    let wants_dns = |engine: QemuTestEngine, id: &str, mode| {
        let root = tempfile::tempdir().unwrap();
        let core = Core::new(android_config(root.path()), vec![Arc::new(engine)], None).unwrap();
        core.set_android_memory_info(host_memory());
        let prom = root.path().join("prom.bin");
        std::fs::write(&prom, [0u8; 16]).unwrap();
        let created = core
            .create_machine(CreateRequest {
                name: "dns".into(),
                offering: id.into(),
                boot_prom: Some(prom),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(created.wait(Some(WAIT)), OperationState::Succeeded);
        let machine = core
            .open_machine(&created.result_machine().unwrap())
            .unwrap();
        machine.set_network(mode, "", None, None).unwrap();
        machine.settings().unwrap().network.host_dns
    };
    use crate::NetworkMode as N;
    assert!(wants_dns(QemuTestEngine::iris(), "indy.1", N::User));
    assert!(!wants_dns(QemuTestEngine::iris(), "indy.1", N::Private));
    assert!(!wants_dns(QemuTestEngine::iris(), "indy.1", N::None));
    assert!(!wants_dns(QemuTestEngine::new(), "octane2.1", N::User));
}

#[test]
fn android_firmware_only_iris_failure_cleans_its_atomic_stage() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::iris())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    let operation = core
        .create_machine(CreateRequest {
            name: "iris-needs-prom".into(),
            offering: "indy.1".into(),
            engine: Some("iris".into()),
            system_disk: None,
            ..Default::default()
        })
        .unwrap();

    match operation.wait(Some(WAIT)) {
        OperationState::Failed(error) => {
            assert!(error.message.to_ascii_lowercase().contains("prom"));
        }
        other => panic!("firmware-only Iris create without its PROM should fail: {other:?}"),
    }
    assert!(!root.path().join("iris-needs-prom").exists());
    assert!(root
        .path()
        .read_dir()
        .unwrap()
        .filter_map(|entry| entry.ok())
        .all(|entry| !entry
            .file_name()
            .to_string_lossy()
            .starts_with(".origami-create-")));
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn android_atomic_image_copy_can_use_engine_resolved_qemu_firmware() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    let disk = root.path().join("system.raw");
    std::fs::write(&disk, [0u8; 512]).unwrap();

    let operation = core
        .create_machine(CreateRequest {
            name: "qemu-no-local-prom".into(),
            offering: "octane2.1".into(),
            engine: Some("qemu".into()),
            system_disk: Some(super::super::SystemDisk::Image {
                file: disk,
                copy: true,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = core
        .open_machine(&operation.result_machine().unwrap())
        .unwrap();
    assert_eq!(machine.settings().unwrap().drives.len(), 1);
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn an_open_core_checks_start_memory_after_another_core_edits_machine_toml() {
    let root = tempfile::tempdir().unwrap();
    let (first, second, key) = shared_qemu_machine(root.path());
    let stale = first.open_machine(&key).unwrap();
    let editing = second.open_machine(&key).unwrap();
    assert!(stale.android_memory_admission().allowed);

    editing.apply_change(&Change::SetMemory(128)).unwrap();
    assert_eq!(stale.inner.model.lock().unwrap().memory.per_node_mib, 64);
    assert!(!stale.android_memory_admission().allowed);
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn start_refuses_a_machine_whose_on_disk_memory_changed_after_open() {
    let root = tempfile::tempdir().unwrap();
    let (first, second, key) = shared_qemu_machine(root.path());
    let stale = first.open_machine(&key).unwrap();
    let editing = second.open_machine(&key).unwrap();
    editing.apply_change(&Change::SetMemory(128)).unwrap();

    let operation = stale.start().unwrap();
    match operation.wait(Some(WAIT)) {
        OperationState::Failed(error) => {
            assert!(
                error.message.contains("enough free memory"),
                "{}",
                error.message
            );
        }
        other => panic!("stale Core start was not refused: {other:?}"),
    }
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn android_does_not_offer_an_engine_it_would_not_start_the_machine_on() {
    let root = tempfile::tempdir().unwrap();
    let (_, _, key) = shared_qemu_machine(root.path());
    let iris = QemuTestEngine::with_engine("iris", "octane2");
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new()), Arc::new(iris)],
        None,
    )
    .unwrap();
    let rows = core.open_machine(&key).unwrap().engine_rows().unwrap();
    let unsupported = super::super::android_machines::unsupported_problem();
    let refused = |row: &super::super::EngineRow| row.notes.iter().any(|note| note == unsupported);
    assert_eq!(rows.iter().map(refused).collect::<Vec<_>>(), [false, true]);
}

/// Android starts an Octane2 on QEMU only, and the changes iris kept come along.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn android_offers_to_copy_the_disk_of_an_imported_octane2_of_iris() {
    let root = tempfile::tempdir().unwrap();
    let (_, _, key) = shared_qemu_machine(root.path());
    let source = Path::new(&key);
    let base = source.join("drives/disk.chd");
    std::fs::create_dir_all(source.join("drives")).unwrap();
    let chd =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../origami-qemu/tests/fixtures/synthetic.chd");
    std::fs::copy(chd, &base).unwrap();
    let mut file = origami_machine::read_machine(source).unwrap();
    file.switch_engine("iris", &[]);
    let drive = serde_json::json!({
        "name": "system", "type": "disk", "image": "drives/disk.chd",
        "bus": 0, "target": 1, "overlay": true,
    });
    file.drive.push(serde_json::from_value(drive).unwrap());
    origami_machine::write_machine(source, &file).unwrap();
    let slot = origami_machine::sha256_hex(b"0:1");
    let writes = source.join("state/iris-overlays").join(slot);
    std::fs::create_dir_all(&writes).unwrap();
    let identity = origami_machine::protected_media::BaseIdentity::read(&base).unwrap();
    let identity = serde_json::to_vec(&identity).unwrap();
    std::fs::write(writes.join("base.json"), identity).unwrap();
    std::fs::write(writes.join("diff.chd"), b"guest writes").unwrap();
    std::fs::write(writes.join("ready"), b"1\n").unwrap();

    let open = |library: &Path| {
        let iris = QemuTestEngine::with_engine("iris", "octane2");
        let engines: Vec<Arc<dyn Engine>> = vec![Arc::new(QemuTestEngine::new()), Arc::new(iris)];
        Core::new(android_config(library), engines, None).unwrap()
    };
    // An export needs a private folder outside the library.
    let away = tempfile::tempdir().unwrap();
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(away.path(), private).unwrap();
    let staged = away.path().join("shared");
    let machine = open(root.path()).open_machine(&key).unwrap();
    let exported = machine.export_snapshot(&staged).unwrap().wait(Some(WAIT));
    assert_eq!(exported, OperationState::Succeeded);
    let phone = open(&away.path().join("phone"));
    let import = phone.import_snapshot(&staged, "Octane2").unwrap();
    assert_eq!(import.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = phone.open_machine(&import.result_machine().unwrap());
    let rows = machine.unwrap().engine_rows().unwrap();
    let unsupported = super::super::android_machines::unsupported_problem();
    assert!(rows[1].current && rows[1].notes.iter().any(|note| note == unsupported));
    let drives: Vec<_> = rows[0].drives.iter().map(|drive| &drive.title).collect();
    assert_eq!(drives, ["System disk"], "{:?}", rows[0].notes);
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn start_refuses_an_unapproved_product_changed_after_open() {
    let root = tempfile::tempdir().unwrap();
    let (first, second, key) = shared_qemu_machine(root.path());
    let stale = first.open_machine(&key).unwrap();
    let editing = second.open_machine(&key).unwrap();
    let _lock = origami_machine::control::lock_for_edit(Path::new(&key), "testing").unwrap();
    let mut file = origami_machine::read_machine(Path::new(&key)).unwrap();
    file.machine.product = "o2".into();
    origami_machine::write_machine(Path::new(&key), &file).unwrap();
    drop(_lock);

    let operation = stale.start().unwrap();
    match operation.wait(Some(WAIT)) {
        OperationState::Failed(error) => assert_eq!(error.kind, ErrorKind::Unsupported),
        other => panic!("start launched an unapproved model: {other:?}"),
    }
    assert!(editing.view().state == super::super::MachineState::NotRunning);
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn concurrent_starts_hold_memory_through_pause_and_release_on_exit() {
    use super::super::{Control, StopKind};
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(AndroidHostMemory {
        total_bytes: 1000 * 1024 * 1024,
        available_bytes: 1000 * 1024 * 1024,
        low_memory: false,
    });
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let mut machines = Vec::new();
    for name in ["first", "second"] {
        let created = core
            .create_machine(CreateRequest {
                name: name.into(),
                offering: "octane2.1".into(),
                engine: Some("qemu".into()),
                boot_prom: Some(prom.clone()),
                memory_per_node_mib: Some(64),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(created.wait(Some(WAIT)), OperationState::Succeeded);
        machines.push(
            core.open_machine(&created.result_machine().unwrap())
                .unwrap(),
        );
    }
    let gate = Arc::new(std::sync::Barrier::new(3));
    let threads: Vec<_> = machines
        .iter()
        .cloned()
        .map(|machine| {
            let gate = gate.clone();
            std::thread::spawn(move || {
                gate.wait();
                machine.start().unwrap().wait(Some(WAIT))
            })
        })
        .collect();
    gate.wait();
    let states: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(
        states
            .iter()
            .filter(|s| **s == OperationState::Succeeded)
            .count(),
        1
    );
    let winner = states
        .iter()
        .position(|s| *s == OperationState::Succeeded)
        .unwrap();
    let loser = 1 - winner;
    machines[winner].control(Control::Pause).unwrap();
    assert!(!machines[loser].android_memory_admission().allowed);
    assert_eq!(
        machines[winner]
            .stop(StopKind::Force)
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let deadline = std::time::Instant::now() + WAIT;
    while !machines[loser].android_memory_admission().allowed {
        assert!(
            std::time::Instant::now() < deadline,
            "exited reservation was not released"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        machines[loser].start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn cancelled_start_releases_its_pending_memory_reservation() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(QemuTestEngine::new());
    let core = Core::new(android_config(root.path()), vec![engine.clone()], None).unwrap();
    core.set_android_memory_info(AndroidHostMemory {
        total_bytes: 1000 * 1024 * 1024,
        available_bytes: 1000 * 1024 * 1024,
        low_memory: false,
    });
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let created = core
        .create_machine(CreateRequest {
            name: "cancel".into(),
            offering: "octane2.1".into(),
            engine: Some("qemu".into()),
            boot_prom: Some(prom),
            memory_per_node_mib: Some(64),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(created.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = core
        .open_machine(&created.result_machine().unwrap())
        .unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *engine.plan_gate.lock().unwrap() = Some((entered_tx, release_rx));
    let start = machine.start().unwrap();
    entered_rx.recv_timeout(WAIT).unwrap();
    assert!(!fits(&core));
    assert!(start.cancel());
    release_tx.send(()).unwrap();
    assert_eq!(start.wait(Some(WAIT)), OperationState::Cancelled);
    assert!(fits(&core));
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn watcher_spawn_failure_releases_memory_before_engine_launch() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(QemuTestEngine::new());
    let core = Core::new(android_config(root.path()), vec![engine.clone()], None).unwrap();
    core.set_android_memory_info(AndroidHostMemory {
        total_bytes: 1000 * 1024 * 1024,
        available_bytes: 1000 * 1024 * 1024,
        low_memory: false,
    });
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let created = core
        .create_machine(CreateRequest {
            name: "watch".into(),
            offering: "octane2.1".into(),
            engine: Some("qemu".into()),
            boot_prom: Some(prom),
            memory_per_node_mib: Some(64),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(created.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = core
        .open_machine(&created.result_machine().unwrap())
        .unwrap();
    machine
        .inner
        .shared
        .fail_watch_spawn
        .store(true, std::sync::atomic::Ordering::Release);
    assert!(matches!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Failed(_)
    ));
    assert!(engine.fake.sessions().is_empty());
    assert!(fits(&core));
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn failed_watcher_handoff_reaps_exited_session_before_next_admission() {
    use super::super::StopKind;
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(QemuTestEngine::new());
    let core = Core::new(android_config(root.path()), vec![engine], None).unwrap();
    core.set_android_memory_info(AndroidHostMemory {
        total_bytes: 1000 * 1024 * 1024,
        available_bytes: 1000 * 1024 * 1024,
        low_memory: false,
    });
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let created = core
        .create_machine(CreateRequest {
            name: "handoff".into(),
            offering: "octane2.1".into(),
            engine: Some("qemu".into()),
            boot_prom: Some(prom),
            memory_per_node_mib: Some(64),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(created.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = core
        .open_machine(&created.result_machine().unwrap())
        .unwrap();
    machine
        .inner
        .shared
        .fail_watch_handoff
        .store(true, std::sync::atomic::Ordering::Release);
    assert_eq!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert!(!fits(&core));
    assert_eq!(
        machine.stop(StopKind::Force).unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let deadline = std::time::Instant::now() + WAIT;
    while !fits(&core) {
        assert!(std::time::Instant::now() < deadline, "exit was not reaped");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_size_the_device_cannot_hold_is_blocked_in_the_core_words() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    let choices = |core: &Core| {
        let all = core.catalogue().unwrap();
        all.iter()
            .find(|o| o.id == "octane2.1")
            .unwrap()
            .memory_choices
            .clone()
    };
    // No reading of the device's memory yet: nothing can be promised.
    let unknown = choices(&core);
    assert!(!unknown.is_empty());
    for c in &unknown {
        assert!(!c.allowed, "{} MiB", c.mib);
        assert_eq!(
            c.problem.as_deref(),
            Some(AndroidError::OrigamiCouldntCheckTheMemoryAvailable.text())
        );
    }
    core.set_android_memory_info(AndroidHostMemory {
        total_bytes: 400 * 1024 * 1024,
        available_bytes: 400 * 1024 * 1024,
        low_memory: false,
    });
    let small = choices(&core);
    let blocked: Vec<_> = small.iter().filter(|c| !c.allowed).collect();
    assert!(!blocked.is_empty(), "{small:?}");
    for c in blocked {
        assert_eq!(
            c.problem.as_deref(),
            Some(AndroidError::NeedsMoreMemoryThanThisDeviceHas.text())
        );
    }
    assert!(small
        .iter()
        .filter(|c| c.allowed)
        .all(|c| c.problem.is_none()));
    // The system's own low-memory flag blocks every size however much is free.
    core.set_android_memory_info(AndroidHostMemory {
        total_bytes: 32 * 1024 * 1024 * 1024,
        available_bytes: 32 * 1024 * 1024 * 1024,
        low_memory: true,
    });
    for c in choices(&core) {
        assert!(!c.allowed, "{} MiB", c.mib);
        assert_eq!(
            c.problem.as_deref(),
            Some(AndroidError::NeedsMoreMemoryThanThisDeviceHas.text())
        );
    }
    core.set_android_memory_info(host_memory());
    let roomy = choices(&core);
    let sixty_four = roomy.iter().find(|c| c.mib == 64).unwrap();
    assert!(sixty_four.allowed && sixty_four.problem.is_none());
}

/// Whether the description says the 64 MiB Octane2 fits beside what runs.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn fits(core: &Core) -> bool {
    let all = core.catalogue().unwrap();
    let octane = all.iter().find(|o| o.id == "octane2.1").unwrap();
    octane
        .memory_choices
        .iter()
        .find(|c| c.mib == 64)
        .unwrap()
        .allowed
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn the_android_profile_decides_offerings_offline_creation_and_removal_on_any_host() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(QemuTestEngine::new());
    let mut config = android_config(root.path());
    config.trash = |path| std::fs::remove_dir_all(path).map_err(|e| e.to_string());
    let core = Core::new(config, vec![engine], None).unwrap();
    let ids: Vec<_> = core
        .catalogue()
        .unwrap()
        .into_iter()
        .map(|o| o.id)
        .collect();
    assert_eq!(ids, ["octane2.1"]);

    core.set_android_memory_info(host_memory());
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let created = core
        .create_machine(CreateRequest {
            name: "m".into(),
            offering: "octane2.1".into(),
            boot_prom: Some(prom),
            memory_per_node_mib: Some(64),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        created.wait(Some(Duration::from_secs(10))),
        OperationState::Succeeded
    );
    let key = created.result_machine().unwrap();
    assert_eq!(
        core.open_machine(&key)
            .unwrap()
            .settings()
            .unwrap()
            .network
            .mode,
        crate::NetworkMode::None
    );
    core.remove_machine(&key).unwrap();
    assert!(!Path::new(&key).exists());
}

#[test]
fn the_fake_engine_on_an_android_profile_is_neither_filtered_nor_memory_gated() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(FakeEngine::new())],
        None,
    )
    .unwrap();
    let all = core.catalogue().unwrap();
    let fake = all.iter().find(|o| o.id == "fake.1").unwrap();
    assert!(!fake.memory_choices.is_empty());
    assert!(fake
        .memory_choices
        .iter()
        .all(|c| c.allowed && c.problem.is_none()));
}

#[test]
fn the_desktop_profile_lists_every_offering_and_leaves_networking_on() {
    let root = tempfile::tempdir().unwrap();
    let mut config = Config::new(root.path());
    config.profile = HostProfile::desktop();
    let core = Core::new(config, vec![Arc::new(QemuTestEngine::new())], None).unwrap();
    let ids: Vec<_> = core
        .catalogue()
        .unwrap()
        .into_iter()
        .map(|o| o.id)
        .collect();
    assert_eq!(ids, ["octane2.1", "o2.1"]);
}

#[test]
fn an_offering_says_where_its_firmware_comes_from_and_which_memory_this_host_runs() {
    use super::super::FirmwareSource;
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::iris())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    let indy = core.catalogue().unwrap().remove(0);
    assert_eq!(indy.firmware, FirmwareSource::Bundled);
    let choices: Vec<_> = indy
        .memory_choices
        .iter()
        .map(|c| (c.mib, c.allowed))
        .collect();
    assert_eq!(choices, [(64, true), (128, false)]);
    assert!(indy.memory_choices[1].problem.is_some());

    let mut config = Config::new(root.path());
    config.profile = HostProfile::desktop();
    let desktop = Core::new(config, vec![Arc::new(QemuTestEngine::iris())], None).unwrap();
    let indy = desktop.catalogue().unwrap().remove(0);
    assert_eq!(indy.firmware, FirmwareSource::Bundled);
    assert!(indy
        .memory_choices
        .iter()
        .all(|c| c.allowed && c.problem.is_none()));
    let mut config = Config::new(root.path());
    config.profile = HostProfile::desktop();
    let qemu = Core::new(config, vec![Arc::new(QemuTestEngine::new())], None).unwrap();
    assert_eq!(
        qemu.catalogue().unwrap()[0].firmware,
        FirmwareSource::Downloaded
    );
}

#[test]
fn the_android_profile_refuses_an_image_used_in_place_and_an_empty_disk() {
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    let image = root.path().join("disk.img");
    std::fs::write(&image, vec![0u8; 1 << 16]).unwrap();
    for system_disk in [
        super::super::SystemDisk::Image {
            file: image,
            copy: false,
            overlay: false,
        },
        super::super::SystemDisk::Empty { gb: 1 },
    ] {
        let refused = core.create_machine(CreateRequest {
            name: "m".into(),
            offering: "octane2.1".into(),
            memory_per_node_mib: Some(64),
            system_disk: Some(system_disk),
            ..Default::default()
        });
        assert_eq!(refused.err().map(|e| e.kind), Some(ErrorKind::Invalid));
    }
    assert!(!root.path().join("m").exists());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_machine_says_why_it_cannot_start_under_each_rule() {
    use super::super::StartProblemKind;
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let make = |name: &str, mib| {
        let op = core
            .create_machine(CreateRequest {
                name: name.into(),
                offering: "octane2.1".into(),
                boot_prom: Some(prom.clone()),
                memory_per_node_mib: Some(mib),
                ..Default::default()
            })
            .unwrap();
        op.wait(Some(Duration::from_secs(10)));
        core.open_machine(&op.result_machine().unwrap()).unwrap()
    };
    let small = make("small", 64);
    assert_eq!(small.start_problem(), None);
    let listed = core.list_machines().unwrap();
    assert!(listed
        .iter()
        .all(|m| m.network_mode == Some(crate::NetworkMode::None)));
    assert!(listed.iter().all(|m| m.start_problem.is_none()));

    core.set_android_memory_info(AndroidHostMemory {
        total_bytes: 400 * 1024 * 1024,
        available_bytes: 400 * 1024 * 1024,
        low_memory: false,
    });
    assert_eq!(
        small.start_problem().map(|p| p.kind),
        Some(StartProblemKind::Memory)
    );
    let listed = core.list_machines().unwrap();
    assert_eq!(
        listed[0].start_problem.as_ref().map(|p| p.kind),
        Some(StartProblemKind::Memory)
    );
    core.set_android_memory_info(host_memory());

    small
        .set_network(crate::NetworkMode::Vmnet, "", None, None)
        .unwrap();
    assert_eq!(
        small.start_problem().map(|p| p.kind),
        Some(StartProblemKind::NetworkMode)
    );
    small
        .set_network(crate::NetworkMode::User, "", None, None)
        .unwrap();
    assert_eq!(small.start_problem(), None);
    let started = small.start().unwrap();
    started.wait(Some(Duration::from_secs(10)));
    assert_eq!(
        small.start_problem().map(|p| p.kind),
        Some(StartProblemKind::Running)
    );
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_machine_lists_the_network_modes_its_host_offers_and_starts() {
    use crate::NetworkMode as M;
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::new())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let op = core
        .create_machine(CreateRequest {
            name: "m".into(),
            offering: "octane2.1".into(),
            boot_prom: Some(prom),
            memory_per_node_mib: Some(64),
            ..Default::default()
        })
        .unwrap();
    op.wait(Some(Duration::from_secs(10)));
    let machine = core.open_machine(&op.result_machine().unwrap()).unwrap();
    let rows = |m: &super::super::Machine| {
        m.network_choices()
            .unwrap()
            .into_iter()
            .map(|c| (c.choice.mode, c.selected, c.enabled))
            .collect::<Vec<_>>()
    };
    // Off is selected, User and Private both start, and there is no Bridged.
    assert_eq!(
        rows(&machine),
        [
            (M::User, false, true),
            (M::Private, false, true),
            (M::None, true, true)
        ]
    );
    let mut config = Config::new(root.path());
    config.profile = HostProfile::for_platform(crate::facade::Platform::Macos);
    let mac = Core::new(config, vec![Arc::new(QemuTestEngine::new())], None).unwrap();
    let machine = mac.open_machine(&op.result_machine().unwrap()).unwrap();
    let modes: Vec<_> = rows(&machine).into_iter().map(|r| r.0).collect();
    assert_eq!(modes, [M::User, M::Private, M::Vmnet, M::None]);
    assert!(rows(&machine).iter().all(|r| r.2));
}

#[test]
fn the_new_machine_form_is_checked_by_the_core() {
    use super::super::{DiskChoice, FormField as F, FormProblemKind as K, NewMachineForm};
    let root = tempfile::tempdir().unwrap();
    let core = Core::new(
        android_config(root.path()),
        vec![Arc::new(QemuTestEngine::iris())],
        None,
    )
    .unwrap();
    core.set_android_memory_info(host_memory());
    std::fs::create_dir(root.path().join("taken")).unwrap();
    std::fs::write(root.path().join("taken/machine.toml"), "").unwrap();
    let good = NewMachineForm {
        offering: Some(("indy.1".into(), "iris".into())),
        name: "indy".into(),
        memory_mib: Some(64),
        disk: DiskChoice::NoDisk,
        ready_chosen: false,
        image_chosen: false,
        firmware_chosen: true,
        ready_available: false,
    };
    let fields = |form: &NewMachineForm| {
        core.check_new_machine(form)
            .unwrap()
            .problems
            .into_iter()
            .map(|p| (p.field, p.kind))
            .collect::<Vec<_>>()
    };
    assert!(core.check_new_machine(&good).unwrap().can_create);
    let with = |f: &dyn Fn(&mut NewMachineForm)| {
        let mut form = good.clone();
        f(&mut form);
        form
    };
    assert_eq!(
        fields(&with(&|f| f.name = "taken".into())),
        [(F::Name, K::NameTaken)]
    );
    assert_eq!(
        fields(&with(&|f| f.name = "a/b".into())),
        [(F::Name, K::Invalid)]
    );
    assert_eq!(
        fields(&with(&|f| f.offering = None)),
        [(F::Offering, K::Missing)]
    );
    assert_eq!(
        fields(&with(&|f| f.memory_mib = Some(128))),
        [(F::Memory, K::NotOffered)]
    );
    assert_eq!(fields(&with(&|f| f.firmware_chosen = false)), []);
    let mut config = android_config(root.path());
    config.profile.user_firmware_engines = &["iris"];
    let asking = Core::new(config, vec![Arc::new(QemuTestEngine::iris())], None).unwrap();
    asking.set_android_memory_info(host_memory());
    let missing = asking
        .check_new_machine(&with(&|f| f.firmware_chosen = false))
        .unwrap()
        .problems
        .into_iter()
        .map(|p| (p.field, p.kind))
        .collect::<Vec<_>>();
    assert_eq!(missing, [(F::Firmware, K::Missing)]);
    assert_eq!(
        fields(&with(&|f| f.disk = DiskChoice::Image)),
        [(F::Disk, K::Missing)]
    );
    assert_eq!(
        fields(&with(&|f| f.disk = DiskChoice::Install)),
        [(F::Disk, K::NotOffered)]
    );
    let disks = core.check_new_machine(&good).unwrap().disks;
    let install = disks
        .iter()
        .find(|d| d.option.choice == DiskChoice::Install)
        .unwrap();
    assert!(!install.offered && install.reason.is_some());
}
